//! port-of: tests/e2e/browser-initial-crash.spec.ts
//!
//! TS runs `BrowserService` in a bare Electron process: the guest's first request is held, the
//! renderer is crashed before the first document commits, and the service must retry the
//! pending URL (not reload an empty history). Here the real app's browser service drives the real
//! bundled CEF engine (`SidecarBrowserEngine::with_binary`) against a loopback server; the crash is
//! `Page.crash` (`webContents.forcefullyCrashRenderer()`), and the app's browser tick runs the
//! recovery timer. TS's `report.before` / `report.requests` / `report.url` are asserted as-is.

#![cfg(target_os = "macos")]

use aiden_core::Clock as _;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_browser::engine::{BrowserEngine, SidecarBrowserEngine};
use aiden_e2e::{AppHarness, Options};
use aiden_feature_browser::{BrowserHost, BrowserPanelCommand};
use serde_json::{Value, json};

fn bundled_browser_engine() -> std::path::PathBuf {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/Aiden Browser Engine.app/Contents/MacOS/aiden-browser-engine");
    assert!(path.is_file(), "the real browser engine is missing at {}", path.display());
    path
}

/// The TS server: `/first` holds its first request open and serves the second; anything else 204.
fn crash_server(requests: Arc<AtomicUsize>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().expect("addr").port();
    std::thread::spawn(move || {
        let mut held = Vec::new();
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let mut buf = [0_u8; 4096];
            let n = stream.read(&mut buf).unwrap_or(0);
            let request = String::from_utf8_lossy(&buf[..n]).into_owned();
            if !request.starts_with("GET /first ") {
                drop(stream.write_all(b"HTTP/1.1 204 No Content\r\nconnection: close\r\n\r\n"));
                continue;
            }
            if requests.fetch_add(1, Ordering::SeqCst) == 0 {
                held.push(stream);
                continue;
            }
            let body = "<!doctype html><title>Recovered first document</title>";
            drop(write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            ));
        }
    });
    format!("http://127.0.0.1:{port}/first")
}

/// `guest.isCrashed()`, `guest.isLoadingMainFrame()`, `guest.getURL()` from the engine.
fn native(engine: &SidecarBrowserEngine, tab: &str) -> Value {
    engine.interact(tab, "native_state", json!({})).expect("native page state")
}

/// ts: current native crash before the first commit retries its pending URL
#[test]
fn current_native_crash_before_the_first_commit_retries_its_pending_url() {
    let requests = Arc::new(AtomicUsize::new(0));
    let url = crash_server(Arc::clone(&requests));
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    let engine = Arc::new(SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral());
    let installed: Arc<dyn BrowserEngine> = engine.clone();
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(installed));

    let target = url.clone();
    app.h.update(move |s, tx| {
        s.on_browser_command(BrowserPanelCommand::Create { url: Some(target), profile_id: None }, tx);
    });
    let ws = app.h.state().active_browser_workspace_id();
    let tab_id = app.h.state().services.browser.get_state(&ws).active_tab_id.expect("the created tab");
    app.wait_until("the first request is held", |_| requests.load(Ordering::SeqCst) == 1);
    let pending = native(&engine, &tab_id);
    assert_eq!(pending["url"], json!(""), "no document committed: {pending}");
    assert_eq!(engine.latest_page_update(&tab_id).map_or(0, |u| u.committed_navigation), 0);

    // `guest.forcefullyCrashRenderer()` and its `render-process-gone`.
    engine.interact(&tab_id, "kill_renderers", json!({})).expect("crash the renderer");
    // The crash arrives as an engine page update; fold it in before the app's tick can run the
    // recovery (no frame is pumped here).
    let clock = aiden_core::SystemClock::new();
    let deadline = clock.monotonic() + std::time::Duration::from_secs(5);
    let crashed_state = loop {
        if let Some(state) = app.h.state().services.browser.apply_engine_page_updates(&ws)
            && state.tabs.iter().any(|t| t.id == tab_id && t.crashed)
        {
            break state;
        }
        assert!(
            clock.monotonic() < deadline,
            "the crash reaches the tab: native {} update {:?}",
            native(&engine, &tab_id),
            engine.latest_page_update(&tab_id)
        );
        std::thread::park_timeout(std::time::Duration::from_millis(20));
    };
    let tab = crashed_state.tabs.iter().find(|t| t.id == tab_id).expect("tab").clone();
    let native_before = native(&engine, &tab_id);
    let before = json!({
        "nativeCrashed": native_before["crashed"],
        "nativeLoading": native_before["loading"],
        "crashed": tab.crashed,
        "loading": tab.loading,
    });
    assert_eq!(before, json!({ "nativeCrashed": true, "nativeLoading": true, "crashed": true, "loading": false }));
    app.h.update(|s, _| s.accept_browser_snapshot(crashed_state));

    // The app's browser tick runs the recovery: it loads the pending URL again.
    app.wait_until("the first document recovers", |a| {
        let state = a.h.state().services.browser.get_state(&ws);
        state.tabs.iter().any(|t| t.id == tab_id && t.title == "Recovered first document" && !t.loading && !t.crashed)
    });
    let recovered_native = native(&engine, &tab_id);
    assert_eq!(recovered_native["url"], json!(url));
    assert_eq!(recovered_native["crashed"], json!(false));
    assert_eq!(recovered_native["loading"], json!(false));
    assert_eq!(requests.load(Ordering::SeqCst), 2);
    let recovered = app.h.state().services.browser.get_state(&ws);
    let recovered = recovered.tabs.iter().find(|t| t.id == tab_id).expect("tab");
    assert!(!recovered.crashed);
    assert!(!recovered.loading);
    assert_eq!(url::Url::parse(&recovered.url).expect("url").path(), "/first");
    engine.shutdown();
}
