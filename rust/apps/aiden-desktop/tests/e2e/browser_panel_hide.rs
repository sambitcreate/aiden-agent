//! port-of: renderer/components/browser-panel.test.tsx
//!
//! The `native browser hides behind app overlays and never closes tabs on panel hide` case. The
//! React case greps browser-panel.tsx for the hide path (`present … visible: false`, the
//! annotate/grab `enabled: false` cleanup, the "Browser tabs" strip, ⌘. on Annotate) and service.ts
//! for the guest identity. Here the same behaviour runs in the app on the real engine: closing the
//! Environment hides the shown page and ends a running annotation picker and Element Grab, the tabs
//! survive, and reopening shows the same page again. The overlay occlusion half is the menus case
//! in `browser_menus_over_page` (Rune draws the page inside the panel tree, so app overlays sit
//! above it), and the guest identity half is `browser_guest_identity`.

#![cfg(target_os = "macos")]

use std::sync::Arc;

use aiden_browser::engine::{BrowserEngine, SidecarBrowserEngine};
use aiden_browser::types::{BrowserAgentAccess, BrowserDefaults};
use aiden_e2e::{AppHarness, Options};
use aiden_feature_browser::{BrowserHost as _, BrowserPanelCommand};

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

const NAME: &str = "Hide fixture";

fn ws(app: &AppHarness) -> String {
    app.h.state().active_browser_workspace_id()
}

fn tab_visible(app: &AppHarness, tab_id: &str) -> Option<bool> {
    let state = app.h.state().services.browser.get_state(&ws(app));
    state.tabs.iter().find(|t| t.id == tab_id).map(|t| t.visible == Some(true))
}

/// ts: native browser hides behind app overlays and never closes tabs on panel hide
#[test]
fn native_browser_hides_behind_app_overlays_and_never_closes_tabs_on_panel_hide() {
    // `DEFAULT_BROWSER_SETTINGS.agentAccess === "allow"`.
    assert_eq!(BrowserDefaults::default().agent_access, BrowserAgentAccess::Allow);

    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    let engine: Arc<dyn BrowserEngine> =
        Arc::new(SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral());
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(engine));
    std::fs::write(
        app.workspace_dir().join("page.html"),
        format!("<!doctype html><title>{NAME}</title><main><h1>Hide me</h1><p>Body text</p></main>"),
    )
    .expect("write page.html");
    let workspace = ws(&app);
    let opener = workspace.clone();
    app.h.update(move |s, tx| s.preview_workspace_file(&opener, "page.html", None, tx).expect("open_file"));
    app.wait_until("the page opens", |a| {
        let service = &a.h.state().services.browser;
        drop(service.apply_engine_page_updates(&ws(a)));
        service.get_state(&ws(a)).tabs.iter().any(|t| t.title == NAME && !t.loading)
    });
    let service = Arc::clone(&app.h.state().services.browser);
    let tab_id =
        service.get_state(&workspace).tabs.iter().find(|t| t.title == NAME).expect("the page's tab").id.clone();
    let shown = tab_id.clone();
    app.wait_until("the page is shown", move |a| tab_visible(a, &shown) == Some(true));
    let tabs_before = service.get_state(&workspace).tabs.len();

    // The annotation picker runs in the shown page; hiding the panel turns it off
    // (`annotate … enabled: false`) and hides the page (`present … visible: false`).
    let picker_tab = tab_id.clone();
    app.h.update(move |s, tx| {
        s.on_browser_command(BrowserPanelCommand::Annotate { tab_id: picker_tab, enabled: true }, tx);
    });
    assert_eq!(app.h.state().browser.ui.annotation_picking.as_deref(), Some(tab_id.as_str()));
    app.h.update(|s, tx| s.close_environment_panel(tx));
    app.pump();
    assert_eq!(app.h.state().browser.ui.annotation_picking, None, "hiding the panel ends the picker");
    assert_eq!(tab_visible(&app, &tab_id), Some(false), "the hidden panel hides the page");
    assert_eq!(service.get_state(&workspace).tabs.len(), tabs_before, "hiding never closes a tab");

    // Reopening shows the same page; Element Grab then ends when the panel hides again
    // (`grab … enabled: false`), and the tab still survives.
    app.h.update(|s, tx| s.reveal_browser_surface(tx));
    let shown = tab_id.clone();
    app.wait_until("the same page shows again", move |a| tab_visible(a, &shown) == Some(true));
    let grab_tab = tab_id.clone();
    app.h.update(move |s, tx| s.on_browser_command(BrowserPanelCommand::Grab { tab_id: grab_tab, enabled: true }, tx));
    app.wait_until("Element Grab runs", |a| a.h.state().browser.grab.session.is_some());
    app.h.update(|s, tx| s.close_environment_panel(tx));
    app.pump();
    assert!(app.h.state().browser.grab.session.is_none(), "hiding the panel ends Element Grab");
    let state = service.get_state(&workspace);
    assert!(state.tabs.iter().all(|t| !t.grabbing.unwrap_or(false)), "no tab is left grabbing");
    assert_eq!(tab_visible(&app, &tab_id), Some(false));
    assert_eq!(state.tabs.len(), tabs_before, "hiding never closes a tab");
}
