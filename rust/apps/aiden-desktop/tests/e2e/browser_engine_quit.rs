//! Rust-only e2e (no TS spec twin; `main/index.ts` quit: `loadedBrowser.shutdown()`).
//!
//! Quitting the app ends its browser: TS closes every tab on quit and Electron's guest pages die
//! with the app. The Rust engine is a separate CEF process, so the app has to end it; an engine
//! left running would keep its renderer and GPU processes alive after the app. A loopback page only.

use std::sync::Arc;

use aiden_browser::engine::BrowserEngine as _;
use aiden_e2e::{AppHarness, Options};
use aiden_feature_browser::{BrowserHost, BrowserPanelCommand};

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
            let body = "<!doctype html><title>Quit fixture</title><body>Quit fixture</body>";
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

#[cfg(target_os = "macos")]
#[test]
fn quitting_the_app_ends_its_browser_engine() {
    let server = spawn_page_server();
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    let engine =
        Arc::new(aiden_browser::engine::SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral());
    let injected = Arc::clone(&engine);
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(injected));
    let url = format!("http://127.0.0.1:{server}/");
    app.h.update(move |s, tx| {
        s.on_browser_command(BrowserPanelCommand::Create { url: Some(url), profile_id: None }, tx);
    });
    app.wait_until("the browser page shows", |a| a.role("button", "Browser menu").is_some());
    assert!(engine.is_running(), "opening a page starts the engine");

    // Something else may still hold the browser service (a tool, a background job); quitting
    // must end the engine anyway.
    let still_held = Arc::clone(&app.h.state().services.browser);
    drop(app);
    assert!(!engine.is_running(), "the app's browser engine ended with the app");
    drop(still_held);
}
