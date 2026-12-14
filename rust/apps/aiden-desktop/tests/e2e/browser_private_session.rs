//! Rust-only (the TS cases are unit tests of `BrowserPrivateSession` in
//! `main/services/browser/private-session.test.ts`): the app's private tabs share one in-memory
//! engine session, and closing the last one wipes it before the next private tab opens
//! (`service.ts`: `privateSession.open(open)` in `create`, `privateSession.clear()` in `close`).
//! Runs the bundled CEF engine against a loopback page served by the test.

use std::sync::Arc;

use aiden_browser::engine::UserAction;
use aiden_e2e::{AppHarness, Options};

fn bundled_browser_engine() -> std::path::PathBuf {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/Aiden Browser Engine.app/Contents/MacOS/aiden-browser-engine");
    assert!(
        path.is_file(),
        "the real browser engine is missing at {}: run `cargo xtask build-browser-engine --release`",
        path.display()
    );
    path
}

fn spawn_page_server() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().expect("addr").port();
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            drop(stream.set_nonblocking(false));
            let mut buf = [0u8; 2048];
            drop(stream.read(&mut buf));
            let body = "<!doctype html><title>Private fixture</title><body>Private fixture</body>";
            drop(stream.write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            ));
        }
    });
    port
}

fn evaluate(service: &aiden_browser::engine::BrowserService, tab_id: &str, expression: &str) -> serde_json::Value {
    service
        .engine()
        .interact(tab_id, "evaluate", serde_json::json!({ "expression": expression }))
        .expect("evaluate")
        .get("value")
        .cloned()
        .unwrap_or_default()
}

#[cfg(target_os = "macos")]
#[test]
fn private_tabs_share_one_session_and_the_last_close_wipes_it_before_the_next_private_tab() {
    let port = spawn_page_server();
    let url = format!("http://127.0.0.1:{port}/");
    let mut app =
        AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace").with_workspace_permission("ask"));
    app.finish_lm_studio_onboarding();
    let engine =
        Arc::new(aiden_browser::engine::SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral());
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(engine));
    let ws = app.h.state().active_browser_workspace_id();
    let service = Arc::clone(&app.h.state().services.browser);
    let open = |profile: &str| {
        service
            .create_tab(UserAction::explicit(), &ws, Some(&url), Some(profile), None, true)
            .expect("open the loopback page")
            .tab_id
            .expect("tab id")
    };
    let state = "({cookie: document.cookie, stored: localStorage.getItem('login')})";
    let empty = serde_json::json!({ "cookie": "", "stored": null });

    for cycle in 0..3 {
        let first = open("incognito");
        assert_eq!(evaluate(&service, &first, state), empty, "cycle {cycle} starts from an empty session");
        evaluate(
            &service,
            &first,
            &format!(
                "document.cookie = 'login=cycle-{cycle}; max-age=3600'; localStorage.setItem('login', 'cycle-{cycle}'); 0"
            ),
        );
        // A second private tab reuses the same session while the first is open.
        let second = open("incognito");
        assert_eq!(
            evaluate(&service, &second, state),
            serde_json::json!({ "cookie": format!("login=cycle-{cycle}"), "stored": format!("cycle-{cycle}") })
        );
        // The person's own profile never sees private state.
        let default = open("default");
        assert_eq!(evaluate(&service, &default, "document.cookie"), serde_json::json!(""));
        service.close_tab(&ws, &default).expect("close the default tab");
        service.close_tab(&ws, &first).expect("close a private tab");
        // One private tab is still open: nothing is cleared yet.
        assert_eq!(evaluate(&service, &second, "document.cookie"), serde_json::json!(format!("login=cycle-{cycle}")));
        service.close_tab(&ws, &second).expect("close the last private tab");
    }
    let last = open("incognito");
    assert_eq!(evaluate(&service, &last, state), empty, "the last close wiped the private session");
    service.close_tab(&ws, &last).expect("close");
}
