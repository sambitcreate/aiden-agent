//! port-of: renderer/shared/mcp-apps.test.ts
//!
//! The guest pages of inline visuals and connectors' apps, run by the real browser engine: a
//! document of any size draws, its messages arrive, and nothing outside its origins is reached.
//! Every server is on loopback.

use std::io::{Read as _, Write as _};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_browser::engine::{BrowserEngine as _, SidecarBrowserEngine};
use aiden_browser::guest_page::{GuestPage, GuestPageEvent};
use aiden_shared::mcp_apps::McpAppCsp;
use serde_json::{Value, json};

fn engine() -> SidecarBrowserEngine {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/Aiden Browser Engine.app/Contents/MacOS/aiden-browser-engine");
    assert!(path.is_file(), "the real browser engine is missing: run `cargo xtask build-browser-engine`");
    SidecarBrowserEngine::with_binary(path).ephemeral()
}

/// The first message `tab`'s guest posts.
#[track_caller]
fn first_message(engine: &SidecarBrowserEngine, tab: &str) -> Value {
    let watch = aiden_e2e::Stopwatch::start();
    loop {
        for event in engine.take_guest_events(tab) {
            if let GuestPageEvent::Message(data) = event {
                return data;
            }
        }
        assert!(!watch.passed(Duration::from_secs(30)), "the guest never spoke");
        aiden_e2e::pause(Duration::from_millis(20));
    }
}

/// rust-only: a visual with its chart library inlined passes 2 MB, the longest address Chromium
/// opens, and still draws in its opaque origin
#[test]
fn a_visual_larger_than_a_browser_address_draws_and_speaks() {
    let engine = engine();
    let library = "x".repeat(5 * 1024 * 1024);
    let document = format!(
        "<!doctype html><script>/*{library}*/</script><script>addEventListener('load', () => parent.postMessage({{ origin: String(self.origin), mode: document.compatMode }}, '*'))</script>"
    );
    let page = GuestPage::visual("guest-large", document, "Large", "#ffffff").sized(600.0, 400.0);
    engine.create_guest_page(&page).expect("open the page");
    assert_eq!(first_message(&engine, "guest-large"), json!({ "origin": "null", "mode": "CSS1Compat" }));
}

/// Remembers what pages ask it for.
fn beacon() -> (u16, Arc<Mutex<Vec<String>>>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().expect("addr").port();
    let heard = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&heard);
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut buffer = [0_u8; 4096];
            let read = stream.read(&mut buffer).unwrap_or(0);
            let request = String::from_utf8_lossy(&buffer[..read]).into_owned();
            log.lock().expect("beacon").push(request.lines().next().unwrap_or_default().to_owned());
            drop(stream.write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n"));
        }
    });
    (port, heard)
}

/// ts: an app frame may load its document but never navigate away from it
///
/// main asks `mcpAppFrameLeavesDocument` before each navigation of the frame; here the engine
/// cancels every one of a guest page's that is not its own document. The app reaches no origin its
/// connector did not declare by any other way out either.
#[test]
fn an_app_reaches_no_origin_its_connector_did_not_declare() {
    let engine = engine().with_test_hooks();
    let (port, heard) = beacon();
    let target = format!("http://127.0.0.1:{port}");
    let app = format!(
        "<!doctype html><script>
        const tries = [fetch('{target}/fetch'), new Promise((_, no) => {{ const i = new Image(); i.onerror = no; i.src = '{target}/image'; }})];
        Promise.allSettled(tries).then((all) => {{
          parent.postMessage(all.map((one) => one.status), '*');
          location.href = '{target}/navigate';
        }});
        </script>"
    );
    let page = GuestPage::mcp_app("guest-app", &app, "App", &McpAppCsp::default(), "#ffffff").sized(600.0, 400.0);
    engine.create_guest_page(&page).expect("open the page");
    assert_eq!(first_message(&engine, "guest-app"), json!(["rejected", "rejected"]));
    // A page that navigated away would have asked the server first; one more round trip shows it did not.
    engine.interact("guest-app", "evaluate", json!({ "expression": "1" })).expect("the host page still answers");
    assert_eq!(*heard.lock().expect("beacon"), Vec::<String>::new());
}

/// rust-only: the engine admits a guest page's requests to the origins Aiden gave it and refuses
/// every other one, whatever the page's own policy says
#[test]
fn the_engine_itself_holds_a_guest_page_to_its_origins() {
    // Chromium keeps a page off this Mac's own addresses by itself, which test hooks lift.
    let engine = engine().with_test_hooks();
    let (port, heard) = beacon();
    let target = format!("http://127.0.0.1:{port}");
    for (tab, origins) in [("refused", vec!["https://example.org".to_owned()]), ("admitted", vec![target.clone()])] {
        let html = format!(
            "<script>window.__aidenGuestOpen = () => {{}}; const i = new Image(); i.onerror = () => {{ document.title = 'tried'; }}; i.src = '{target}/{tab}';</script>"
        );
        let page = GuestPage {
            tab_id: tab.to_owned(),
            url: format!("data:text/html,{}", html.replace(' ', "%20")),
            document: String::new(),
            width: 300.0,
            height: 200.0,
            allowed_origins: origins,
        };
        engine.create_guest_page(&page).expect("open the page");
        let watch = aiden_e2e::Stopwatch::start();
        while engine.interact(tab, "evaluate", json!({ "expression": "document.title" })).expect("the page answers")["value"]
            != "tried"
        {
            assert!(!watch.passed(Duration::from_secs(30)), "{tab}: the image never settled");
            aiden_e2e::pause(Duration::from_millis(20));
        }
    }
    assert_eq!(*heard.lock().expect("beacon"), ["GET /admitted HTTP/1.1"]);
}
