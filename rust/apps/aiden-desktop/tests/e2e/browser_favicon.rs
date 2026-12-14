//! port-of: renderer/components/browser-panel.test.tsx
//!
//! "screenshot success requires a written file and favicon failures keep the globe affordance".
//! The TS case reads `browser-panel.tsx`'s source for `savedBrowserScreenshotPath(saved)`, the
//! "Screenshot saved" toast, `failedSource !== src` and `<Globe aria-hidden="true" />`. Here the
//! real app runs both on the bundled CEF engine (ephemeral profile, loopback pages): a page's
//! favicon (`page-favicon-updated` → `tab.favicon`, downloaded by the engine) shows in the tab
//! row; a favicon that fails to load keeps the globe; Capture screenshot shows "Screenshot saved"
//! only for a written file.

#![cfg(target_os = "macos")]

use std::sync::Arc;

use aiden_browser::engine::{SidecarBrowserEngine, UserAction};
use aiden_e2e::{AppHarness, Options};
use aiden_feature_browser::BrowserPanelCommand;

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

fn png() -> Vec<u8> {
    let image = image::RgbaImage::from_pixel(16, 16, image::Rgba([0, 160, 255, 255]));
    let mut out = std::io::Cursor::new(Vec::new());
    image.write_to(&mut out, image::ImageFormat::Png).expect("png");
    out.into_inner()
}

/// `/good` links a real PNG icon, `/bad` an icon whose bytes are not an image.
fn spawn_site() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().expect("addr").port();
    let icon = png();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let icon = icon.clone();
            std::thread::spawn(move || {
                use std::io::{Read, Write};
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let request = String::from_utf8_lossy(&buf[..n]);
                let path = request.split_whitespace().nth(1).unwrap_or("/").to_owned();
                let (kind, body): (&str, Vec<u8>) = match path.as_str() {
                    "/good" => (
                        "text/html",
                        b"<!doctype html><title>Good icon</title><link rel=icon href=/good.png><h1>Good</h1>".to_vec(),
                    ),
                    "/bad" => (
                        "text/html",
                        b"<!doctype html><title>Bad icon</title><link rel=icon href=/bad.png><h1>Bad</h1>".to_vec(),
                    ),
                    "/good.png" => ("image/png", icon),
                    "/bad.png" => ("image/png", b"not an image".to_vec()),
                    _ => ("text/plain", Vec::new()),
                };
                let status = if body.is_empty() { "404 Not Found" } else { "200 OK" };
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                drop(stream.write_all(head.as_bytes()));
                drop(stream.write_all(&body));
            });
        }
    });
    port
}

fn favicon_shown(app: &AppHarness, tab_id: &str) -> bool {
    let key = format!("browser-tab-favicon-{tab_id}");
    app.h.elements().iter().any(|e| !e.inert && e.key.as_deref() == Some(key.as_str()) && e.role == "image")
}

fn tab_favicon(app: &AppHarness, tab_id: &str) -> Option<String> {
    let ws = app.h.state().active_browser_workspace_id();
    app.h.state().services.browser.get_state(&ws).tabs.into_iter().find(|t| t.id == tab_id)?.favicon
}

/// ts: screenshot success requires a written file and favicon failures keep the globe affordance
#[test]
fn screenshot_success_requires_a_written_file_and_favicon_failures_keep_the_globe_affordance() {
    let port = spawn_site();
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    let engine = Arc::new(SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral());
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(engine));
    let service = Arc::clone(&app.h.state().services.browser);
    let ws = app.h.state().active_browser_workspace_id();
    let open = |url: String| {
        service
            .create_tab(UserAction::explicit(), &ws, Some(&url), None, None, true)
            .expect("open the loopback page")
            .tab_id
            .expect("tab id")
    };
    let good = open(format!("http://127.0.0.1:{port}/good"));
    let bad = open(format!("http://127.0.0.1:{port}/bad"));
    // The floating preview shows the panel's own tab strip (`browser-tabs` with each favicon).
    let float_id = bad.clone();
    app.h.update(move |s, tx| {
        aiden_feature_browser::BrowserHost::on_browser_command(
            s,
            BrowserPanelCommand::Float { tab_id: float_id.clone(), floating: true },
            tx,
        );
    });
    let (g, b) = (good.clone(), bad.clone());
    app.wait_until("both pages name their favicons", move |a| {
        tab_favicon(a, &g).is_some_and(|url| url.ends_with("/good.png"))
            && tab_favicon(a, &b).is_some_and(|url| url.ends_with("/bad.png"))
    });
    let g = good.clone();
    app.wait_until("the good favicon in its tab row", move |a| favicon_shown(a, &g));
    // The broken icon never replaces the globe (`failedSource === src`).
    let b = bad.clone();
    app.wait_until("the broken favicon to fail", move |a| {
        a.h.state().browser.favicons.failed(&tab_favicon(a, &b).unwrap_or_default())
    });
    assert!(!favicon_shown(&app, &bad), "a failed favicon keeps the globe");
    snap_light_dark(&mut app, "browser-tab-favicons");

    // Screenshot: only a written file says saved.
    app.click_role("button", "Browser menu");
    app.wait_until("the Browser menu", |a| a.role("menuitem", "Capture screenshot").is_some());
    app.click_role("menuitem", "Capture screenshot");
    app.answer_file_dialog(None);
    assert!(!app.has_text("Screenshot saved"));
    let target = app.root().join("favicon-shot.png");
    app.click_role("button", "Browser menu");
    app.wait_until("the Browser menu", |a| a.role("menuitem", "Capture screenshot").is_some());
    app.click_role("menuitem", "Capture screenshot");
    app.answer_file_dialog(Some(target.clone()));
    app.wait_until("the saved toast", |a| a.has_text("Screenshot saved"));
    let written = std::fs::read(&target).expect("the screenshot file");
    assert_eq!(&written[1..4], b"PNG");
}

/// Light and dark snapshots of the app (scratch profile) when `AIDEN_SNAP_DIR` is set.
fn snap_light_dark(app: &mut AppHarness, name: &str) {
    let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") else { return };
    std::fs::create_dir_all(&dir).expect("snap dir");
    for (mode, suffix) in [(aiden_theme::AppearanceMode::Light, "light"), (aiden_theme::AppearanceMode::Dark, "dark")] {
        app.h.update(move |s, _| {
            let mut cfg = s.appearance.clone();
            cfg.mode = mode;
            drop(aiden_feature_settings::SettingsHost::save_appearance(s, &cfg));
        });
        app.advance_clock(600);
        app.pump();
        drop(app.h.snap_to(std::path::Path::new(&dir).join(format!("{name}-{suffix}.png"))));
    }
    app.h.update(|s, _| {
        let mut cfg = s.appearance.clone();
        cfg.mode = aiden_theme::AppearanceMode::Light;
        drop(aiden_feature_settings::SettingsHost::save_appearance(s, &cfg));
    });
    app.pump();
}
