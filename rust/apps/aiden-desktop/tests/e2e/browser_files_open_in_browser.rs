//! port-of: renderer/components/browser-panel.test.tsx
//!
//! The `HTML and PDF files expose a saved workspace file preview through the browser service`
//! case. React greps files-panel.tsx for the "Open in Browser" button, its `open_file` command and
//! its `html?|pdf` filter; here the Files editor's button runs in the app: it shows for HTML and PDF
//! files only, and pressing it opens the saved file in a browser tab through the browser file
//! service (the person's `open_file`, on the bundled CEF engine and its loopback preview origin).

#![cfg(target_os = "macos")]

use std::sync::Arc;

use aiden_browser::engine::{BrowserEngine, SidecarBrowserEngine};
use aiden_desktop::environment_ui::FILE_OPEN_IN_BROWSER_KEY;
use aiden_e2e::{AppHarness, Options};
use aiden_shell::top_bar::ENVIRONMENT_TOGGLE_KEY;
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

fn ws(app: &AppHarness) -> String {
    app.h.state().active_browser_workspace_id()
}

fn select_file(app: &mut AppHarness, name: &str) {
    let tree = app.role("region", "Workspace files").expect("Workspace files region");
    let row = app
        .within(&tree.info.path, "button")
        .into_iter()
        .find(|n| n.name() == Some(name))
        .unwrap_or_else(|| panic!("{name} in the Files tree"));
    app.h.click_node(&row);
    app.pump();
}

fn open_in_browser_shown(app: &AppHarness) -> bool {
    app.h.by_key(FILE_OPEN_IN_BROWSER_KEY).is_some()
}

/// ts: HTML and PDF files expose a saved workspace file preview through the browser service
#[test]
fn html_and_pdf_files_expose_a_saved_workspace_file_preview_through_the_browser_service() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    let dir = app.workspace_dir();
    std::fs::write(
        dir.join("page.html"),
        "<!doctype html><title>Saved page</title><main id=\"saved\">Saved body</main>",
    )
    .expect("write page.html");
    std::fs::write(dir.join("notes.md"), "plain notes\n").expect("write notes.md");
    let pdf = b"%PDF-1.4\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1>>endobj\n3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 200]>>endobj\ntrailer<</Root 1 0 R>>\n%%EOF\n";
    std::fs::write(dir.join("report.pdf"), pdf).expect("write report.pdf");
    app.finish_lm_studio_onboarding();
    app.resize((1600.0, 900.0));
    let engine: Arc<dyn BrowserEngine> =
        Arc::new(SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral());
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(engine));

    let toggle = app.h.by_key(ENVIRONMENT_TOGGLE_KEY).expect("environment toggle button");
    app.h.click_node(&toggle);
    app.pump();
    let panel = app.role("complementary", "Environment work surface").expect("panel");
    let files_btn =
        app.within(&panel.info.path, "button").into_iter().find(|n| n.name() == Some("Files")).expect("Files");
    app.h.click_node(&files_btn);
    app.wait_until("the listing", |a| a.h.by_key("file-row-notes.md").is_some());

    // `/\.(?:html?|pdf)$/iu`: a Markdown file has no Open in Browser.
    select_file(&mut app, "notes.md");
    assert!(!open_in_browser_shown(&app), "notes.md offers no Open in Browser");

    // HTML: the button shows and opens the saved file in Browser.
    select_file(&mut app, "page.html");
    let button = app.role("button", "Open in Browser").expect("Open in Browser on page.html");
    if let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") {
        std::fs::create_dir_all(&dir).expect("snap dir");
        for (mode, name) in [(aiden_theme::AppearanceMode::Light, "light"), (aiden_theme::AppearanceMode::Dark, "dark")]
        {
            app.h.update(move |s, _| {
                let mut cfg = s.appearance.clone();
                cfg.mode = mode;
                drop(aiden_feature_settings::SettingsHost::save_appearance(s, &cfg));
            });
            app.advance_clock(600);
            app.pump();
            drop(app.h.snap_to(std::path::Path::new(&dir).join(format!("files-open-in-browser-{name}.png"))));
        }
    }
    app.h.click_node(&button);
    app.pump();
    app.wait_until("the saved page opens in Browser", |a| {
        let service = &a.h.state().services.browser;
        drop(service.apply_engine_page_updates(&ws(a)));
        service.get_state(&ws(a)).tabs.iter().any(|t| t.title == "Saved page" && !t.loading)
    });
    let service = Arc::clone(&app.h.state().services.browser);
    let workspace = ws(&app);
    let page = service.get_state(&workspace).tabs.into_iter().find(|t| t.title == "Saved page").expect("page tab");
    let body = service
        .engine()
        .interact(&page.id, "evaluate", json!({ "expression": "document.getElementById('saved')?.textContent" }))
        .expect("read the page");
    assert_eq!(body.get("value").and_then(Value::as_str), Some("Saved body"));
    assert!(page.url.starts_with("http://127.0.0.1:"), "a loopback preview origin: {}", page.url);

    // PDF: the button shows too and opens the file's preview in its own tab.
    let tabs_before = service.get_state(&workspace).tabs.len();
    app.h.update(|s, tx| s.open_environment_tab(aiden_desktop::environment_ui::EnvironmentTab::Files, tx));
    app.pump();
    select_file(&mut app, "report.pdf");
    let button = app.role("button", "Open in Browser").expect("Open in Browser on report.pdf");
    app.h.click_node(&button);
    app.pump();
    let tabs = service.get_state(&workspace).tabs;
    assert_eq!(tabs.len(), tabs_before + 1, "the PDF opens in a new tab");
    let pdf_tab = tabs.iter().find(|t| t.id != page.id).expect("the PDF's preview tab");
    assert!(pdf_tab.url.contains("report.pdf"), "the PDF's own preview URL: {}", pdf_tab.url);
    assert!(pdf_tab.url.starts_with("http://127.0.0.1:"), "a loopback preview origin: {}", pdf_tab.url);
}
