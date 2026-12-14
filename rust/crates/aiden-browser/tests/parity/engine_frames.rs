//! Rust-only: Playwright `page.frames()` / `frame.evaluate()` on the real engine for a
//! cross-origin iframe. Site isolation puts `http://localhost:<port>` in its own renderer under an
//! `http://127.0.0.1:<port>` page (an out-of-process iframe), so the engine must attach the
//! iframe target and evaluate in its session, not in the parent's remote-frame placeholder. This
//! is what `tests/e2e/browser-grab.spec.ts` "grabbing inside same-origin and cross-origin frames"
//! drives through `mainFrame.framesInSubtree` + `executeJavaScript`.

#![cfg(target_os = "macos")]

use std::time::Duration;

use aiden_browser::engine::{BrowserEngine, SidecarBrowserEngine, UserAction};
use serde_json::{Value, json};

use crate::generative_ui_containment::{Reply, Site, bundled_browser_engine};

const TAB: &str = "engine-frames";

/// Re-reads `read` on the real clock (the engine runs on its own) until it yields a value.
fn poll<T>(what: &str, mut read: impl FnMut() -> Option<T>) -> T {
    use aiden_core::Clock as _;
    let clock = aiden_core::SystemClock::new();
    let deadline = Duration::from_secs(10);
    loop {
        if let Some(value) = read() {
            return value;
        }
        assert!(clock.monotonic() < deadline, "timed out waiting for {what}");
        std::thread::park_timeout(Duration::from_millis(50));
    }
}

fn frames(engine: &SidecarBrowserEngine) -> Vec<Value> {
    engine
        .interact(TAB, "frames", json!({}))
        .ok()
        .and_then(|v| v.get("frames").and_then(Value::as_array).cloned())
        .unwrap_or_default()
}

fn eval_in(engine: &SidecarBrowserEngine, index: u64, expression: &str) -> Option<Value> {
    engine
        .interact(TAB, "evaluate", json!({ "expression": expression, "frame": index }))
        .ok()
        .map(|v| v["value"].clone())
}

#[test]
fn a_cross_origin_iframe_reports_its_url_and_evaluates_in_its_own_document() {
    let site = Site::listen(|path, _| match path {
        "/cross" => Reply::html(
            r#"<!doctype html><body><button id="cross-cta">Cross</button><iframe src="/nested"></iframe></body>"#,
        ),
        "/nested" => Reply::html(r#"<!doctype html><body><p id="nested">Nested</p></body>"#),
        _ => Reply::html(String::new()),
    });
    let port = site.origin.rsplit(':').next().expect("port").to_owned();
    let cross = format!("http://localhost:{port}/cross");
    let nested = format!("http://localhost:{port}/nested");
    let page = format!(
        r#"<!doctype html><body><iframe id="same" srcdoc="<b id=same-b>Same</b>"></iframe><iframe id="cross" src="{cross}"></iframe></body>"#
    );
    let engine = SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral();
    // The page itself is served from 127.0.0.1 so the iframe is cross-site.
    let host = Site::listen(move |_, _| Reply::html(page.clone()));
    engine
        .create_page(UserAction::explicit(), "ws", TAB, "default", Some(&format!("{}/", host.origin)))
        .expect("open the page in the real engine");

    let listed = poll("the cross-origin frames to load", || {
        let list = frames(&engine);
        let urls: Vec<&str> = list.iter().filter_map(|f| f["url"].as_str()).collect();
        (urls.contains(&cross.as_str()) && urls.contains(&nested.as_str())).then(|| list.clone())
    });
    let urls: Vec<&str> = listed.iter().filter_map(|f| f["url"].as_str()).collect();
    assert_eq!(urls, vec![&format!("{}/", host.origin) as &str, "about:srcdoc", &cross, &nested], "{listed:?}");
    assert!(listed.iter().all(|f| f["url"] != ""), "no frame is an empty placeholder: {listed:?}");

    let index_of =
        |url: &str| listed.iter().find(|f| f["url"] == url).and_then(|f| f["index"].as_u64()).expect("frame");
    let text = poll("evaluate in the cross-origin frame", || {
        eval_in(&engine, index_of(&cross), "document.getElementById('cross-cta')?.textContent ?? null")
            .filter(|v| !v.is_null())
    });
    assert_eq!(text, json!("Cross"));
    assert_eq!(eval_in(&engine, index_of(&cross), "location.href"), Some(json!(cross)));
    let nested_text = poll("evaluate in the nested frame of the cross-origin frame", || {
        eval_in(&engine, index_of(&nested), "document.getElementById('nested')?.textContent ?? null")
            .filter(|v| !v.is_null())
    });
    assert_eq!(nested_text, json!("Nested"));
    engine.shutdown();
}
