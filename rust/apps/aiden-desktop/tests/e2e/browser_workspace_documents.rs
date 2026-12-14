//! port-of: tests/e2e/browser.spec.ts
//!
//! "workspace documents and app links open in the shared browser", through the bundled CEF engine
//! (ephemeral profile). TS's `command(open_file)` is the person's open-file command
//! (`App::preview_workspace_file`, the handler behind Files → Open in Browser and local document
//! links); TS reads pages with `command(evaluate)` and `command(snapshot)`, here the engine
//! evaluate and `BrowserService::snapshot_tab`. TS injects an `<a href>` into the renderer and
//! clicks it; in Rust the app's link opener is the transcript's, so the link sits in a reply.
//! TS prints the guest with `webContents.printToPDF({ pageSize: "A4" })`; the engine's
//! `print_pdf` interaction is the same (DevTools `Page.printToPDF`, A4).

#![cfg(target_os = "macos")]

use std::sync::Arc;

use aiden_browser::engine::{BrowserEngine, SidecarBrowserEngine};
use aiden_e2e::{AppHarness, Options};
use aiden_fake_provider::ToolScenario;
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

fn install_engine(app: &mut AppHarness) {
    let engine: Arc<dyn BrowserEngine> =
        Arc::new(SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral());
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(engine));
}

fn ws(app: &AppHarness) -> String {
    app.h.state().active_browser_workspace_id()
}

fn state(app: &AppHarness) -> aiden_browser::types::BrowserState {
    app.h.state().services.browser.get_state(&ws(app))
}

fn evaluate(app: &AppHarness, tab_id: &str, expression: &str) -> Value {
    app.h
        .state()
        .services
        .browser
        .engine()
        .interact(tab_id, "evaluate", json!({ "expression": expression }))
        .ok()
        .and_then(|v| v.get("value").cloned())
        .unwrap_or(Value::Null)
}

/// `command(page, { action: "open_file", path })` from the person.
fn open_file(app: &mut AppHarness, path: &str) -> Result<(), String> {
    let path = path.to_owned();
    let result = Arc::new(std::sync::Mutex::new(None));
    let out = Arc::clone(&result);
    app.h.update(move |s, tx| {
        let workspace = s.active_browser_workspace_id();
        let opened = s.preview_workspace_file(&workspace, &path, None, tx);
        *out.lock().expect("result") = Some(opened);
    });
    app.pump();
    result.lock().expect("result").take().expect("the command ran")
}

/// ts: workspace documents and app links open in the shared browser
#[test]
fn workspace_documents_and_app_links_open_in_the_shared_browser() {
    let mut app =
        AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace").with_workspace_permission("full"));
    app.finish_lm_studio_onboarding();
    install_engine(&mut app);
    let root = app.workspace_dir().to_path_buf();
    std::fs::create_dir_all(root.join("docs")).expect("docs");
    std::fs::write(
        root.join("docs").join("preview.html"),
        "<!doctype html><title>Workspace preview</title><link rel=\"stylesheet\" href=\"/preview.css\"><h1>Local document</h1>",
    )
    .expect("write the document");
    std::fs::write(root.join("preview.css"), "h1 { color: rgb(12, 34, 56); }").expect("write the stylesheet");
    open_file(&mut app, "docs/preview.html").expect("open_file");
    let tab_id = state(&app).active_tab_id.expect("the document's tab");
    let id = tab_id.clone();
    app.wait_until("the document's title", move |a| {
        state(a).tabs.iter().find(|t| t.id == id).is_some_and(|t| t.title == "Workspace preview")
    });
    let id = tab_id.clone();
    app.wait_until("the root stylesheet applies", move |a| {
        evaluate(a, &id, "getComputedStyle(document.querySelector('h1')).color") == json!("rgb(12, 34, 56)")
    });
    let service = Arc::clone(&app.h.state().services.browser);
    let local_snapshot = service.snapshot_tab(&ws(&app), &tab_id, false).expect("snapshot");
    assert!(!serde_json::to_string(&local_snapshot).expect("json").contains("__aiden_preview"));

    app.h.update(|s, _| {
        s.apply_browser_defaults(|d| d.link_opening = aiden_browser::link_routing::BrowserLinkOpening::Browser)
    });
    let target_url = state(&app).tabs.iter().find(|t| t.id == tab_id).expect("tab").url.clone();
    let prompt = "Link the workspace preview.";
    let linked = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![],
            final_text: format!("[Browser routing fixture]({target_url})"),
        })
        .expect("enqueue the link reply");
    app.click_button("Close environment panel");
    app.send(prompt);
    app.wait_until("the routing link", |a| a.role("link", "Browser routing fixture").is_some());
    assert_eq!(linked.state().error, None);
    app.advance_clock(1000);
    let link = app.role("link", "Browser routing fixture").expect("the link");
    app.h.click_node(&link);
    app.pump();
    // The link points at the already-open tab's own URL: open_link reuses that tab rather than
    // opening a duplicate (per the link-opening spec's tab-reuse rule).
    app.wait_until("one tab", |a| state(a).tabs.len() == 1);
    assert!(open_file(&mut app, "../../etc/passwd").is_err());

    let printed = service.engine().interact(&tab_id, "print_pdf", json!({ "pageSize": "A4" })).expect("printToPDF");
    let pdf_bytes = {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD
            .decode(printed.get("data").and_then(Value::as_str).expect("pdf data"))
            .expect("base64")
    };
    std::fs::write(root.join("preview.pdf"), pdf_bytes).expect("write the pdf");
    open_file(&mut app, "preview.pdf").expect("open_file pdf");
    let pdf_tab = state(&app).active_tab_id.expect("the pdf's tab");
    app.wait_until("the PDF viewer", move |a| {
        evaluate(
            a,
            &pdf_tab,
            "document.contentType === 'application/pdf' || Boolean(document.querySelector('embed[type=\"application/pdf\"]'))",
        ) == json!(true)
    });
    let workspace = ws(&app);
    for tab in state(&app).tabs {
        service.close_tab(&workspace, &tab.id).expect("close");
    }
    service.set_agent_access(&workspace, aiden_browser::types::BrowserAgentAccessOverride::Off);
    assert!(!state(&app).agent_access_allowed);
    let relaunched = app.relaunch();
    let restored = state(&relaunched);
    assert_eq!(restored.agent_access_override, aiden_browser::types::BrowserAgentAccessOverride::Off);
    assert!(!restored.agent_access_allowed);
    assert!(restored.history.is_empty());
    assert!(restored.tabs.is_empty());
}
