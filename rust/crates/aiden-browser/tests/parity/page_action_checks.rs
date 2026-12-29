//! Rust-only: an allowed page action asks for its approval again right before each thing it does to
//! the page (`context.beforeEffect` in `main/services/browser/service.ts:3991,4042,4052,4060,4274`).

use std::sync::{Arc, Mutex};

use aiden_browser::core_helpers::BrowserActionCheck;
use aiden_browser::engine::{BrowserEngine, BrowserEngineError, EnginePageInfo, UserAction};
use aiden_browser::page_actions::{PageActionChecks, run_page_action};
use aiden_browser::types::{BrowserSnapshot, BrowserTab};
use serde_json::{Value, json};

/// What was asked and what reached the page, in order.
type Log = Arc<Mutex<Vec<&'static str>>>;

/// A page whose elements are always ready.
struct Page(Log);

impl Page {
    fn note(&self, what: &'static str) {
        self.0.lock().unwrap().push(what);
    }
}

fn unused<T>() -> Result<T, BrowserEngineError> {
    Err(BrowserEngineError::CommandFailed("unused".to_owned()))
}

impl BrowserEngine for Page {
    fn is_running(&self) -> bool {
        true
    }
    fn create_page(
        &self,
        _: UserAction,
        _: &str,
        _: &str,
        _: &str,
        _: Option<&str>,
    ) -> Result<EnginePageInfo, BrowserEngineError> {
        unused()
    }
    fn navigate(&self, _: &str, _: &str) -> Result<EnginePageInfo, BrowserEngineError> {
        unused()
    }
    fn reload(&self, _: &str, _: bool) -> Result<EnginePageInfo, BrowserEngineError> {
        unused()
    }
    fn go_back(&self, _: &str) -> Result<EnginePageInfo, BrowserEngineError> {
        unused()
    }
    fn go_forward(&self, _: &str) -> Result<EnginePageInfo, BrowserEngineError> {
        unused()
    }
    fn close_page(&self, _: &str) -> Result<(), BrowserEngineError> {
        unused()
    }
    fn snapshot(&self, _: &str, _: &BrowserTab, _: bool) -> Result<BrowserSnapshot, BrowserEngineError> {
        unused()
    }
    fn interact(&self, _: &str, action: &str, params: Value) -> Result<Value, BrowserEngineError> {
        if action == "press" {
            self.note("clear");
            return Ok(Value::Null);
        }
        let expression = params["expression"].as_str().unwrap_or_default();
        if expression.contains("insertText") {
            self.note("insert");
        } else if expression.contains("e.focus()") {
            self.note("focus");
        }
        let value = if expression.contains("Boolean(globalThis.__aidenPlaywright)") {
            json!(true)
        } else if expression.contains("expectHitTarget") {
            json!({ "x": 10.0, "y": 10.0 })
        } else {
            Value::Null
        };
        Ok(json!({ "value": value }))
    }
    fn send_mouse(
        &self,
        _: &str,
        kind: &str,
        _: f32,
        _: f32,
        _: &str,
        _: u32,
        _: i32,
    ) -> Result<(), BrowserEngineError> {
        self.note(match kind {
            "down" => "down",
            "up" => "up",
            _ => "move",
        });
        Ok(())
    }
    fn send_key(&self, _: &str, kind: &str, _: &str, _: Option<&str>, _: u32) -> Result<(), BrowserEngineError> {
        self.note(if kind == "down" { "key" } else { "key up" });
        Ok(())
    }
}

/// Runs `action` until the page moves right before the approval is asked for the `lasts`-th time.
fn run(action: &str, params: &Value, lasts: usize) -> (Result<Value, String>, Vec<&'static str>) {
    let log = Log::default();
    let engine: Arc<dyn BrowserEngine> = Arc::new(Page(Arc::clone(&log)));
    let asked = Arc::clone(&log);
    let going: BrowserActionCheck = Arc::new(|| Ok(()));
    let allowed: BrowserActionCheck = Arc::new(move || {
        let mut log = asked.lock().unwrap();
        log.push("asked");
        let times = log.iter().filter(|what| **what == "asked").count();
        if times < lasts { Ok(()) } else { Err("page navigated".to_owned()) }
    });
    let checks = PageActionChecks::with_before_effect(going, allowed);
    let outcome = run_page_action(&engine, "tab", action, params.clone(), &checks, false);
    let log = log.lock().unwrap().clone();
    (outcome, log)
}

/// rust-only: every press, key and word is preceded at once by the question, and after a no nothing more
/// happens, the release of a button or key that never went down included
#[test]
fn nothing_reaches_a_page_that_was_not_allowed() {
    let typed = json!({ "selector": "#note", "text": "bread" });
    let cases = [
        ("click", json!({ "selector": "#note" }), vec!["down"]),
        ("click", json!({ "x": 10, "y": 10 }), vec!["down"]),
        ("type", typed, vec!["focus", "insert"]),
        ("type", json!({ "text": "bread" }), vec!["focus", "insert"]),
        ("type", json!({ "selector": "#note", "text": "", "clear": true }), vec!["focus", "clear"]),
        ("press", json!({ "key": "Enter" }), vec!["key"]),
    ];
    for (action, params, effects) in cases {
        let (outcome, log) = run(action, &params, usize::MAX);
        assert_eq!(outcome, Ok(Value::Null), "{action} {params}");
        for effect in effects {
            let at = log.iter().position(|what| *what == effect).unwrap_or_else(|| panic!("no {effect}: {log:?}"));
            assert_eq!(log[at - 1], "asked", "{action} {params}: {log:?}");
        }
        for times in 1..=log.iter().filter(|what| **what == "asked").count() {
            let (outcome, log) = run(action, &params, times);
            assert_eq!(outcome, Err("page navigated".to_owned()), "{action} {params}");
            assert_eq!(log.last(), Some(&"asked"), "{action} {params}: {log:?}");
        }
    }
}
