//! port-of: main/services/browser/pip-feed.test.ts
//!
//! Rust-side app coverage: browser Picture in Picture through the real app and the bundled CEF engine (no TS
//! e2e covers it; `main/services/browser/pip-feed.test.ts` specs the feed and lease, and
//! `pictureInPicture` in service.ts the window). The Browser menu's "Open separate preview
//! window" records `pictureInPicture`, opens the always-on-top preview and feeds it the tab's
//! painted frames; the preview holds the tab's throttling lease only while it is viewed
//! (`PipSchedulingLease`), keeps a tab the panel hides painting, and "Close separate preview
//! window", the window's own close button and closing the tab each end it. Headless runs open no
//! OS window (`rune::open_window`), so the main window steps the preview as the window's poll
//! would. A loopback page only.

use std::sync::{Arc, Mutex, PoisonError};

use aiden_desktop::browser_pip::PipSession;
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
            let body = "<!doctype html><title>Preview fixture</title>\
                <body style='margin:0;background:rgb(30, 90, 160)'>Picture in Picture fixture</body>";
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

fn lock(session: &Arc<Mutex<PipSession>>) -> std::sync::MutexGuard<'_, PipSession> {
    session.lock().unwrap_or_else(PoisonError::into_inner)
}

fn active_tab(app: &AppHarness) -> aiden_browser::types::BrowserTab {
    let ws = app.h.state().active_browser_workspace_id();
    let state = app.h.state().services.browser.get_state(&ws);
    let id = state.active_tab_id.clone().expect("an active tab");
    state.tabs.into_iter().find(|t| t.id == id).expect("the active tab")
}

fn session(app: &AppHarness, tab_id: &str) -> Option<Arc<Mutex<PipSession>>> {
    app.h.state().browser_pips.session(tab_id)
}

fn choose(app: &mut AppHarness, item: &str) {
    app.click_role("button", "Browser menu");
    app.wait_until("the Browser menu", |a| a.role("menuitem", item).is_some());
    app.click_role("menuitem", item);
}

#[cfg(target_os = "macos")]
#[test]
fn picture_in_picture_feeds_an_always_on_top_preview_and_holds_the_tab_awake_only_while_viewed() {
    let server = spawn_page_server();
    let url = format!("http://127.0.0.1:{server}/");
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    let engine =
        Arc::new(aiden_browser::engine::SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral());
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(engine));
    let create_url = url.clone();
    app.h.update(move |s, tx| {
        s.on_browser_command(BrowserPanelCommand::Create { url: Some(create_url), profile_id: None }, tx);
    });
    app.wait_until("the browser page shows", |a| a.role("button", "Browser menu").is_some());
    let tab = active_tab(&app).id;
    let service = Arc::clone(&app.h.state().services.browser);
    assert_eq!(active_tab(&app).picture_in_picture, Some(false), "tabs start without a preview");

    choose(&mut app, "Open separate preview window");
    assert_eq!(active_tab(&app).picture_in_picture, Some(true), "`tab.state.pictureInPicture = enabled`");
    let preview = session(&app, &tab).expect("the preview window's feed");
    app.wait_until("the preview paints the page", |a| session(a, &tab).is_some_and(|s| lock(&s).painted().0 > 0));
    assert!(lock(&preview).lease_active(), "a viewed preview holds the tab's lease");
    assert!(!service.background_throttling(&tab), "the previewed tab is not throttled");

    // The panel hides the tab: the preview keeps it painting.
    let ws = app.h.state().active_browser_workspace_id();
    service.present_tab(&ws, &tab, false, None, None);
    assert!(!service.tab_scheduling(&tab).expect("scheduling").hidden, "a previewed hidden tab keeps painting");
    let before = lock(&preview).painted().0;
    service
        .engine()
        .interact(
            &tab,
            "evaluate",
            serde_json::json!({ "expression": "document.body.style.background='rgb(160, 40, 40)'" }),
        )
        .expect("repaint the page");
    app.wait_until("the preview shows the hidden tab's new frame", |a| {
        session(a, &tab).is_some_and(|s| lock(&s).painted().0 > before)
    });

    // Minimizing releases the lease; restoring takes it back (`pip.on("minimize" | "restore")`).
    {
        let mut s = lock(&preview);
        assert!(!s.step(false), "a minimized preview paints nothing");
        assert!(!s.lease_active());
    }
    assert!(service.background_throttling(&tab), "a minimized preview gives the tab's lease back");
    assert!(service.tab_scheduling(&tab).expect("scheduling").hidden, "the hidden tab may throttle again");
    {
        let mut s = lock(&preview);
        s.step(true);
        assert!(s.lease_active(), "restoring re-acquires the lease");
    }
    assert!(!service.background_throttling(&tab));
    service.present_tab(&ws, &tab, true, None, None);

    // The menu item turns it off: the window closes and the lease is released.
    choose(&mut app, "Close separate preview window");
    assert_eq!(active_tab(&app).picture_in_picture, Some(false));
    assert!(session(&app, &tab).is_none(), "the preview window closed");
    assert!(lock(&preview).is_closed());
    assert!(service.background_throttling(&tab), "closing the preview releases the tab");

    // The window's own close button (`pip.once("closed")`) turns the option off.
    choose(&mut app, "Open separate preview window");
    let reopened = session(&app, &tab).expect("a new preview");
    lock(&reopened).dispose();
    app.wait_until("the option turns off with the window", |a| {
        active_tab(a).picture_in_picture == Some(false) && session(a, &tab).is_none()
    });
    assert!(service.background_throttling(&tab));

    // Closing the tab destroys its preview.
    choose(&mut app, "Open separate preview window");
    let last = session(&app, &tab).expect("a third preview");
    let close_tab = tab.clone();
    app.h.update(move |s, tx| s.on_browser_command(BrowserPanelCommand::Close { tab_id: close_tab }, tx));
    app.wait_until("the tab's preview ends", |a| session(a, &tab).is_none());
    assert!(lock(&last).is_closed());
}
