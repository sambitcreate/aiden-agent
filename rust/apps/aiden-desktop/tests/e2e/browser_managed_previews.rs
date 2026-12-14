//! port-of: tests/e2e/browser-lifecycle.spec.ts
//!
//! The managed-preview lifecycle cases, through the bundled CEF engine (ephemeral profile) and the
//! app's own preview service. TS's `command(open_file)` is the person's open-file command
//! (`App::preview_workspace_file`); `workspaces:update { permission: "none" }` is the workspace
//! access control (`App::set_workspace_permission`); `command(agent_access)` is the Browser
//! settings' workspace override (`BrowserPanelCommand::SetWorkspaceAgentAccess`). TS's
//! `listenerAvailable(tab.url)` fetches the preview origin; here a loopback connect to its port.
//! TS holds the agent's file acquisition in a patched `fs.realpath`; here the preview service's
//! acquisition seam holds it at the same point (after admission, before the lease).

#![cfg(target_os = "macos")]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use aiden_browser::engine::{BrowserEngine, SidecarBrowserEngine};
use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_feature_browser::BrowserPanelCommand;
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

fn launch(permission: &str) -> AppHarness {
    let mut app = AppHarness::launch(
        Options::default().with_workspace("Aiden E2E workspace").with_workspace_permission(permission),
    );
    app.finish_lm_studio_onboarding();
    let engine: Arc<dyn BrowserEngine> =
        Arc::new(SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral());
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(engine));
    app
}

fn ws(app: &AppHarness) -> String {
    app.h.state().active_browser_workspace_id()
}

fn state(app: &AppHarness) -> aiden_browser::types::BrowserState {
    app.h.state().services.browser.get_state(&ws(app))
}

/// `command(page, { action: "open_file", path })` from the person: the opened tab's id.
fn open_file(app: &mut AppHarness, path: &str) -> String {
    let path = path.to_owned();
    let result = Arc::new(std::sync::Mutex::new(None));
    let out = Arc::clone(&result);
    app.h.update(move |s, tx| {
        let workspace = s.active_browser_workspace_id();
        *out.lock().expect("result") = Some(s.preview_workspace_file(&workspace, &path, None, tx));
    });
    app.pump();
    result.lock().expect("result").take().expect("the command ran").expect("open_file");
    state(app).active_tab_id.expect("the document's tab")
}

/// The preview origin's port, from the tab's (display) URL `http://127.0.0.1:<port>/...`.
fn preview_port(app: &AppHarness, tab_id: &str) -> u16 {
    let url = state(app).tabs.into_iter().find(|t| t.id == tab_id).expect("the tab").url;
    let rest = url.strip_prefix("http://127.0.0.1:").unwrap_or_else(|| panic!("a loopback preview: {url}"));
    rest.split('/').next().and_then(|port| port.parse().ok()).expect("a preview port")
}

/// `listenerAvailable(tab.url)`.
fn listener_available(port: u16) -> bool {
    std::net::TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
        std::time::Duration::from_millis(1500),
    )
    .is_ok()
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

fn call(name: &str, args: aiden_json::Value) -> ScriptedCall {
    ScriptedCall { name: name.to_owned(), arguments: args.as_object().cloned().unwrap_or_default() }
}

/// ts: workspace access revocation closes managed listeners without removing source files
#[test]
fn workspace_access_revocation_closes_managed_listeners_without_removing_source_files() {
    let mut app = launch("ask");
    let file = app.workspace_dir().join("preview.html");
    std::fs::write(&file, "<!doctype html><p>Permission fixture</p>").expect("write the document");
    let tab_id = open_file(&mut app, "preview.html");
    let port = preview_port(&app, &tab_id);
    assert!(listener_available(port), "the preview listens while its tab shows it");

    let workspace = ws(&app);
    app.h.update(move |s, _| s.set_workspace_permission(&workspace, "none"));
    app.pump();
    app.wait_until("the preview listener to close", move |_| !listener_available(port));
    assert!(state(&app).tabs.is_empty(), "the workspace's browser tabs close");
    assert!(std::fs::read_to_string(&file).expect("the source file").contains("Permission fixture"));
}

/// ts: disabling agent access during file acquisition prevents a late browser tab
#[test]
fn disabling_agent_access_during_file_acquisition_prevents_a_late_browser_tab() {
    let mut app = launch("full");
    let file = app.workspace_dir().join("delayed-preview.html");
    std::fs::write(&file, "<!doctype html><p>Delayed preview</p>").expect("write the document");

    // Hold the agent's acquisition inside the preview service, after the tool was admitted.
    let entered = Arc::new(AtomicBool::new(false));
    let released = Arc::new(AtomicBool::new(false));
    let gate = Arc::new(tokio::sync::Notify::new());
    {
        let (entered, released, gate) = (Arc::clone(&entered), Arc::clone(&released), Arc::clone(&gate));
        let hold: aiden_browser::files::BeforeReadHook = Arc::new(move || {
            let (entered, released, gate) = (Arc::clone(&entered), Arc::clone(&released), Arc::clone(&gate));
            Box::pin(async move {
                entered.store(true, Ordering::SeqCst);
                while !released.load(Ordering::SeqCst) {
                    gate.notified().await;
                }
            })
        });
        app.h.state().services.browser_files.set_before_acquire_for_tests(Some(hold));
    }

    let prompt = "Browser lifecycle scenario: open the delayed workspace document.";
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![
                call("browser", aiden_json::json!({})),
                call("browser_open", aiden_json::json!({ "path": file.to_string_lossy(), "open": true })),
            ],
            final_text: "Delayed preview request finished.".to_owned(),
        })
        .expect("enqueue the scenario");
    app.send_with_button(prompt);
    let held = Arc::clone(&entered);
    app.wait_until("the acquisition to be held", move |_| held.load(Ordering::SeqCst));

    app.h.update(|s, tx| {
        aiden_feature_browser::BrowserHost::on_browser_command(
            s,
            BrowserPanelCommand::SetWorkspaceAgentAccess(aiden_browser::types::BrowserAgentAccessOverride::Off),
            tx,
        );
    });
    released.store(true, Ordering::SeqCst);
    gate.notify_waiters();
    gate.notify_one();
    app.h.state().services.browser_files.set_before_acquire_for_tests(None);

    app.wait_for_reply("Delayed preview request finished.");
    let outcome = scenario.state();
    assert!(outcome.completed);
    let results = serde_json::to_string(&outcome.results).expect("results").to_lowercase();
    assert!(
        ["revoked", "disabled", "closed"].iter().any(|word| results.contains(word)),
        "the browser_open result says the access ended: {results}"
    );
    assert!(state(&app).tabs.is_empty(), "no late browser tab");
    assert!(std::fs::read_to_string(&file).expect("the source file").contains("Delayed preview"));
}

/// ts: replacing a workspace directory revokes its old preview before new file bytes are read
#[test]
fn replacing_a_workspace_directory_revokes_its_old_preview_before_new_file_bytes_are_read() {
    let mut app = launch("ask");
    let root = app.workspace_dir().to_path_buf();
    std::fs::write(root.join("preview.html"), "<!doctype html><p>Original identity</p>").expect("write");
    let tab_id = open_file(&mut app, "preview.html");
    let id = tab_id.clone();
    app.wait_until("the original document", move |a| {
        evaluate(a, &id, "document.body.innerText").as_str().is_some_and(|text| text.contains("Original identity"))
    });
    let port = preview_port(&app, &tab_id);

    let original =
        root.with_file_name(format!("{}-original", root.file_name().expect("workspace folder name").to_string_lossy()));
    std::fs::rename(&root, &original).expect("move the workspace aside");
    std::fs::create_dir(&root).expect("a replacement directory");
    std::fs::write(root.join("preview.html"), "replacement must never be served").expect("write the replacement");

    let response = evaluate(
        &app,
        &tab_id,
        "fetch(location.href).then(async response => ({ status: response.status, text: await response.text() }))",
    );
    assert_eq!(response.get("status"), Some(&json!(403)), "{response}");
    assert!(!response.to_string().contains("replacement must never be served"));
    app.wait_until("the old preview listener to close", move |_| !listener_available(port));

    std::fs::remove_dir_all(&root).expect("remove the replacement");
    std::fs::rename(&original, &root).expect("restore the workspace");
}
