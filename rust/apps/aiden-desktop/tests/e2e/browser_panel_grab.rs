//! port-of: renderer/components/browser-panel.test.tsx
//!
//! The Grab case of `BrowserPanel`, in the real app on the bundled CEF engine (ephemeral profile,
//! a loopback page). TS drives the panel over mocked IPC and emits the `grab` browser event by
//! hand; here the toolbar's Grab element sends the panel's grab command, a click in the page is
//! the capture the runtime hands to the composer (`browserElementGrabDelivery`), a sending composer
//! is the unregistered one, and Shift+Cmd+G is a window key press with focus on the window root
//! (React's window `keydown` listener): once as an auto-repeat (`tx.key_repeat()`, the event's
//! `repeat`) and once as a fresh press.

#![cfg(target_os = "macos")]

use aiden_desktop::browser_grab::GrabSource;
use aiden_e2e::{AppHarness, Options};
use aiden_feature_browser::BrowserHost as _;
use aiden_feature_browser::host::BrowserPanelCommand;

const PAGE: &str = r#"<!doctype html><html><head><title>Grab panel fixture</title></head><body style="margin:0;padding:24px;font:16px system-ui">
<section id="hero" style="padding:24px;background:#eef2ff"><h1>Hello</h1><p>A plain section to grab.</p></section>
</body></html>"#;

fn bundled_browser_engine() -> std::path::PathBuf {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/Aiden Browser Engine.app/Contents/MacOS/aiden-browser-engine");
    assert!(
        path.is_file(),
        "the real browser engine is missing at {}: run `cargo xtask build-browser-engine`",
        path.display()
    );
    path
}

/// A loopback server answering every request with `PAGE`.
fn serve() -> String {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().expect("addr").port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            std::thread::spawn(move || {
                let mut buf = [0u8; 4096];
                drop(stream.read(&mut buf));
                drop(stream.write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{PAGE}",
                        PAGE.len()
                    )
                    .as_bytes(),
                ));
            });
        }
    });
    format!("http://127.0.0.1:{port}/")
}

fn tab(app: &AppHarness, tab_id: &str) -> Option<aiden_browser::types::BrowserTab> {
    let ws = app.h.state().active_browser_workspace_id();
    app.h.state().services.browser.get_state(&ws).tabs.into_iter().find(|t| t.id == tab_id)
}

fn grabbing(app: &AppHarness, tab_id: &str) -> bool {
    tab(app, tab_id).and_then(|t| t.grabbing) == Some(true)
}

fn session_source(app: &AppHarness) -> Option<GrabSource> {
    app.h.state().browser.grab.session.as_ref().map(|s| s.source)
}

/// The middle of `#hero` in page coordinates.
fn hero_point(app: &AppHarness, tab_id: &str) -> (f32, f32) {
    let point = aiden_browser::grab_runtime::grab_eval(
        app.h.state().services.browser.engine().as_ref(),
        tab_id,
        "(() => { const r = document.getElementById('hero').getBoundingClientRect(); return { x: Math.round(r.x + r.width / 2), y: Math.round(r.y + r.height / 2) }; })()",
        None,
    )
    .expect("the hero's point");
    (point["x"].as_f64().expect("x") as f32, point["y"].as_f64().expect("y") as f32)
}

/// A mouse move, a 40ms settle, then a left click in the page.
fn click_in_page(app: &mut AppHarness, tab_id: &str, (x, y): (f32, f32)) {
    let engine = app.h.state().services.browser.engine();
    engine.send_mouse(tab_id, "move", x, y, "primary", 0, 0).expect("move");
    app.advance_clock(40);
    engine.send_mouse(tab_id, "down", x, y, "primary", 0, 1).expect("down");
    engine.send_mouse(tab_id, "up", x, y, "primary", 0, 1).expect("up");
    app.pump();
}

/// `fireEvent.keyDown(window, { key: "G", metaKey: true, shiftKey: true, repeat })`: Rune's
/// auto-repeat delivery (`tx.key_repeat()` true) or a fresh press.
fn shift_cmd_g(app: &mut AppHarness, repeat: bool) {
    if repeat {
        let mods = rune::Mods { shift: true, cmd: true, ..rune::Mods::default() };
        app.h.rt.repeat_key(rune::KeyEvent { key: rune::Key::Command('g'), mods });
        app.pump();
    } else {
        app.press("Shift+Cmd+G");
    }
}

fn chip_count(app: &AppHarness) -> usize {
    let Some(list) = app.role("list", "Selected browser elements") else { return 0 };
    app.within(&list.info.path, "button")
        .into_iter()
        .filter(|n| n.name().is_some_and(|name| name.starts_with("Inspect browser element ")))
        .count()
}

/// ts: Grab toolbar button toggles element grab, shows active status bar, delivers captures to composer, and cancels on Escape
#[test]
fn grab_toolbar_button_toggles_element_grab_shows_active_status_bar_delivers_captures_to_composer_and_cancels_on_escape()
 {
    let url = serve();
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    let engine = std::sync::Arc::new(
        aiden_browser::engine::SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral(),
    );
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(engine));
    app.click_role("button", "Show Environment");
    let surface = app.role("complementary", "Environment work surface").expect("Environment work surface");
    let launcher = app
        .within(&surface.info.path, "button")
        .into_iter()
        .find(|n| n.name() == Some("Browser"))
        .expect("Browser launcher");
    app.h.click_node(&launcher);
    app.pump();
    app.h.update({
        let url = url.clone();
        move |s, tx| s.on_browser_command(BrowserPanelCommand::Create { url: Some(url), profile_id: None }, tx)
    });
    app.pump();
    let tab_id = app.h.state().visible_browser_state().active_tab_id.expect("the opened tab");
    app.wait_until("the page loads", |a| tab(a, &tab_id).is_some_and(|t| t.title == "Grab panel fixture"));
    app.wait_until("the tab is visible", |a| tab(a, &tab_id).and_then(|t| t.visible) == Some(true));

    // Grab sits immediately right of the address form, before Annotate.
    let address = app
        .h
        .elements()
        .into_iter()
        .find(|n| !n.inert && n.key.as_deref() == Some(aiden_feature_browser::panel::BROWSER_ADDRESS_KEY))
        .expect("the address field");
    let grab = app.button("Grab element").expect("Grab element");
    let annotate = app.starting_with("button", "Annotate").expect("Annotate");
    assert!(address.rect[0] + address.rect[2] <= grab.info.rect[0] + 0.5, "Grab button follows address form");
    assert!(
        grab.info.rect[0] + grab.info.rect[2] <= annotate.info.rect[0] + 0.5,
        "Grab button precedes Annotate button"
    );
    assert!(!app.has_state("button", "Grab element", "checked"), "aria-pressed false");

    // Click Grab -> sends grab(enabled: true) with resolved accent and shows status strip.
    app.click_button("Grab element");
    app.wait_until("Stop grabbing is pressed", |a| a.has_state("button", "Stop grabbing", "checked"));
    assert!(grabbing(&app, &tab_id));
    {
        let state = app.h.state();
        let session = state.browser.grab.session.as_ref().expect("a grab session");
        assert!(!session.accent.bg.is_empty() && !session.accent.fg.is_empty(), "grabStart.accent bg and fg");
        assert_eq!(session.source, GrabSource::Toolbar);
    }
    assert!(app.has_text_containing("Click an element to grab for chat"));

    // A grabbed capture reaches the registered composer.
    let hero = hero_point(&app, &tab_id);
    click_in_page(&mut app, &tab_id, hero);
    app.wait_until("the capture reaches the composer", |a| chip_count(a) == 1);
    app.wait_until("the plain click ends grabbing", |a| !grabbing(a, &tab_id));

    // When the composer is unavailable, a clear alert shows instead of a silent drop.
    app.click_button("Grab element");
    app.wait_until("grabbing again", |a| grabbing(a, &tab_id));
    app.h.update(|s, _| s.composer.sending = true);
    click_in_page(&mut app, &tab_id, hero);
    app.wait_until("the unavailable alert", |a| {
        a.has_text_containing(aiden_feature_composer::grab::BROWSER_ELEMENT_GRAB_UNAVAILABLE)
    });
    assert_eq!(chip_count(&app), 1, "the capture is not delivered");
    app.h.update(|s, _| s.composer.sending = false);

    // Pressing Escape while the panel has focus cancels grab.
    if !grabbing(&app, &tab_id) {
        app.click_button("Grab element");
        app.wait_until("grabbing again", |a| grabbing(a, &tab_id));
    }
    app.h.focus("browser-grab-btn");
    app.press("Escape");
    app.wait_until("Escape cancels grabbing", |a| !grabbing(a, &tab_id));
    assert!(app.button("Grab element").is_some());
    assert!(!app.has_state("button", "Grab element", "checked"), "aria-pressed false");

    // Shift+Cmd+G activates grab with source "shortcut" and ignores key auto-repeat.
    app.h.focus("app");
    shift_cmd_g(&mut app, true);
    app.advance_clock(100);
    assert!(!grabbing(&app, &tab_id), "an auto-repeated Shift+Cmd+G starts nothing");
    assert_eq!(session_source(&app), None);
    shift_cmd_g(&mut app, false);
    app.wait_until("the shortcut starts grabbing", |a| grabbing(a, &tab_id));
    assert_eq!(session_source(&app), Some(GrabSource::Shortcut));
}
