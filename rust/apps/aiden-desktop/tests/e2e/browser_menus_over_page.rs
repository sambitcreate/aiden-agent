//! port-of: tests/e2e/browser.spec.ts
//!
//! The `${button} stays above the live responsive browser page` case: a workspace page that
//! paints every animation frame opens through the person's `open_file` (the bundled CEF engine,
//! ephemeral profile, on its private loopback preview origin) in a responsive 1280×720 viewport,
//! and each of the three browser menus (Browser menu, Choose browser profile, Open tabs) opens from
//! the keyboard while the page keeps painting. In Electron the guest is a native view and the
//! menus are OS popups drawn above it; in Rune the page is a surface inside the panel's tree and
//! the menus are popups drawn above that tree, so the same behaviour is asserted: the page stays
//! shown and keeps painting while the menu is open, the menu closes back to its focused,
//! collapsed trigger, and a delayed `present` from a replaced tab never covers the selected page.

#![cfg(target_os = "macos")]

use std::sync::Arc;

use aiden_browser::engine::{BrowserEngine, SidecarBrowserEngine, UserAction};
use aiden_browser::types::{BrowserBounds, BrowserViewport, BrowserViewportMode};
use aiden_e2e::{AppHarness, Options};
use aiden_feature_browser::BrowserHost as _;
use serde_json::{Value, json};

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

const NAME: &str = "Animated browser fixture";

fn ws(app: &AppHarness) -> String {
    app.h.state().active_browser_workspace_id()
}

/// `paintedFrame()`: the page's painted frame count while its tab is shown and its document is
/// visible, else 0.
fn painted_frame(app: &AppHarness) -> u64 {
    let service = Arc::clone(&app.h.state().services.browser);
    let state = service.get_state(&ws(app));
    let Some(tab) = state.tabs.iter().find(|t| t.title == NAME && t.visible == Some(true)) else { return 0 };
    service
        .engine()
        .interact(&tab.id, "evaluate", json!({ "expression": "document.visibilityState === 'visible' ? frames : 0" }))
        .ok()
        .and_then(|v| v.get("value").and_then(Value::as_u64))
        .unwrap_or(0)
}

/// The focused node's role and name (`toBeFocused()`).
fn focused(app: &AppHarness) -> Option<(String, String)> {
    let tree = app.h.tree();
    tree.as_array()?.iter().find(|n| n.get("focused").and_then(Value::as_bool) == Some(true)).map(|n| {
        (
            n.get("role").and_then(Value::as_str).unwrap_or_default().to_owned(),
            n.get("name").and_then(Value::as_str).unwrap_or_default().to_owned(),
        )
    })
}

fn trigger_key(button: &str) -> &'static str {
    match button {
        "Browser menu" => aiden_feature_browser::BROWSER_MORE_MENU_BTN_KEY,
        "Choose browser profile" => aiden_feature_browser::BROWSER_PROFILE_BTN_KEY,
        _ => aiden_desktop::browser::OPEN_TABS_BTN_KEY,
    }
}

/// ts: ${button} stays above the live responsive browser page
#[test]
fn button_stays_above_the_live_responsive_browser_page() {
    for button in ["Browser menu", "Choose browser profile", "Open tabs"] {
        stays_above(button);
    }
}

fn stays_above(button: &str) {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    let engine: Arc<dyn BrowserEngine> =
        Arc::new(SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral());
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(engine));
    std::fs::write(
        app.workspace_dir().join("canvas.html"),
        format!(
            "<!doctype html><title>{NAME}</title>\n      <canvas width=\"80\" height=\"80\"></canvas><script>\n        const ctx = document.querySelector('canvas').getContext('2d');\n        let frames = 0;\n        function draw() {{ ctx.fillStyle = 'hsl(' + ++frames % 360 + ' 100% 50%)'; ctx.fillRect(0, 0, 80, 80); requestAnimationFrame(draw); }}\n        draw();\n      </script>"
        ),
    )
    .expect("write canvas.html");
    let workspace = ws(&app);
    let opener = workspace.clone();
    app.h.update(move |s, tx| s.preview_workspace_file(&opener, "canvas.html", None, tx).expect("open_file"));
    app.wait_until("the animated page opens", |a| {
        let service = &a.h.state().services.browser;
        drop(service.apply_engine_page_updates(&ws(a)));
        service.get_state(&ws(a)).tabs.iter().any(|t| t.title == NAME && !t.loading)
    });
    let service = Arc::clone(&app.h.state().services.browser);
    let tab_id =
        service.get_state(&workspace).tabs.iter().find(|t| t.title == NAME).expect("the page's tab").id.clone();
    let responsive = BrowserViewport {
        mode: BrowserViewportMode::Responsive,
        width: 1280,
        height: 720,
        device_name: None,
        ratio_locked: None,
    };
    let state = service.set_viewport(&workspace, &tab_id, responsive);
    app.h.update(move |s, _| s.accept_browser_snapshot(state));
    let shown = tab_id.clone();
    app.wait_until("the page is shown", move |a| {
        a.h.state().services.browser.get_state(&ws(a)).tabs.iter().any(|t| t.id == shown && t.visible == Some(true))
    });
    assert!(app.role("complementary", "Environment work surface").is_some());

    // The page must stay shown and keep painting while the menu is up.
    let key = trigger_key(button);
    app.h.focus(key);
    app.pump();
    app.press("ArrowDown");
    // `menu.waitForOpen()`.
    app.wait_until("the menu opens", |a| a.role("menu", "").is_some() || !a.all("menuitem").is_empty());
    let first = painted_frame(&app);
    assert!(first > 0, "{button}: the page paints under the open menu");
    app.wait_until("the page keeps painting under the menu", move |a| painted_frame(a) > first);
    if button == "Browser menu" {
        let item = app.role("menuitem", "Zoom in").expect("the Zoom in item");
        app.h.click_node(&item);
    } else {
        app.press("Escape");
    }
    app.pump();
    assert!(!app.has_state("button", button, "expanded"), "{button}: aria-expanded is false once closed");
    assert_eq!(focused(&app), Some(("button".to_owned(), button.to_owned())), "{button}: focus returns to the trigger");
    if button != "Browser menu" {
        return;
    }
    let zoom = service.get_state(&workspace).tabs.iter().find(|t| t.id == tab_id).map(|t| t.zoom);
    assert_eq!(zoom, Some(1.1));
    let replacement = service
        .create_tab(UserAction::explicit(), &workspace, None, None, None, true)
        .expect("create a replacement tab")
        .tab_id
        .expect("replacement id");
    let stale = service.present_tab(
        &workspace,
        &tab_id,
        true,
        Some(BrowserBounds { x: 10.0, y: 10.0, width: 200.0, height: 200.0 }),
        None,
    );
    assert_eq!(stale.state.active_tab_id.as_deref(), Some(replacement.as_str()));
    assert_eq!(stale.state.tabs.iter().find(|t| t.id == tab_id).and_then(|t| t.visible), Some(false));
    assert_eq!(painted_frame(&app), 0);
    let selected = tab_id.clone();
    app.h.update(move |s, tx| {
        s.on_browser_command(aiden_feature_browser::BrowserPanelCommand::Select { tab_id: selected }, tx);
    });
    app.wait_until("the page paints again once selected", |a| painted_frame(a) > 0);
}
