//! port-of: tests/e2e/browser.spec.ts
//!
//! The direct user document link case, through the bundled CEF engine (ephemeral profile). TS
//! injects a relative `<a href>` into the renderer and clicks it; the app's local-link handler
//! supplies only the path, as Files → Open in Browser and terminal document links do. In Rust the
//! same handler is the transcript link opener's `PreviewFile` effect
//! (`App::preview_workspace_file`), so the relative link sits in a reply and the person clicks it.
//! The agent's own `browser_open` of the same document goes through the app's browser tools.
//! TS reads the pages with `command(evaluate)`; here the same page reads go through the engine.

#![cfg(target_os = "macos")]

use std::sync::Arc;

use aiden_browser::engine::{BrowserEngine, SidecarBrowserEngine};
use aiden_e2e::{AppHarness, Options};
use aiden_fake_provider::{ScriptedCall, ToolScenario};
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

fn call(name: &str, args: aiden_json::Value) -> ScriptedCall {
    ScriptedCall { name: name.to_owned(), arguments: args.as_object().cloned().unwrap_or_default() }
}

fn ws(app: &AppHarness) -> String {
    app.h.state().active_browser_workspace_id()
}

fn tabs(app: &AppHarness) -> Vec<aiden_browser::types::BrowserTab> {
    app.h.state().services.browser.get_state(&ws(app)).tabs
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

const CONTENT: &str = "(() => { const heading=document.querySelector('h1'); return heading ? {color:getComputedStyle(heading).color,message:window.previewMessage??null} : null; })()";

fn origin(url: &str) -> String {
    url::Url::parse(url).map(|u| u.origin().ascii_serialization()).unwrap_or_default()
}

/// ts: direct user document links discover static sidecars without widening agent file grants
#[test]
fn direct_user_document_links_discover_static_sidecars_without_widening_agent_file_grants() {
    let mut app =
        AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace").with_workspace_permission("full"));
    app.finish_lm_studio_onboarding();
    let engine: Arc<dyn BrowserEngine> =
        Arc::new(SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral());
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(engine));
    let folder = app.workspace_dir().join("user-preview");
    std::fs::create_dir_all(&folder).expect("folder");
    let write = |name: &str, body: &str| std::fs::write(folder.join(name), body).expect("write fixture");
    write(
        "index.html",
        "<!doctype html><title>User resource preview</title><link rel=\"stylesheet\" href=\"./style.css\"><script type=\"module\" src=\"./main.js\"></script><h1>Local resource graph</h1>",
    );
    write("style.css", "@import \"./colors.css\"; h1 { color: var(--preview-color); }");
    write("colors.css", ":root { --preview-color: rgb(12, 34, 56); }");
    write("main.js", "import { message } from \"./message.js\"; window.previewMessage = message;");
    write("message.js", "export const message = \"static module loaded\";");
    write("unrelated.js", "PRIVATE_UNDECLARED_SIBLING");

    // Exercise the app's real local-link handler, which supplies only the path.
    let link_prompt = "Give me the local resource preview link.";
    let linked = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: link_prompt.to_owned(),
            calls: vec![],
            final_text: "[Open local resource preview](user-preview/index.html)".to_owned(),
        })
        .expect("enqueue the link reply");
    app.send(link_prompt);
    app.wait_until("the local preview link", |a| a.role("link", "Open local resource preview").is_some());
    assert_eq!(linked.state().error, None);
    app.advance_clock(1000);
    let link = app.role("link", "Open local resource preview").expect("the link");
    app.h.click_node(&link);
    app.pump();
    app.wait_until("one user tab", |a| tabs(a).len() == 1);
    let user_tab = tabs(&app).remove(0);
    let user_id = user_tab.id.clone();
    app.wait_until("the user preview loads its static graph", move |a| {
        evaluate(a, &user_id, CONTENT) == json!({ "color": "rgb(12, 34, 56)", "message": "static module loaded" })
    });
    let unrelated = evaluate(
        &app,
        &user_tab.id,
        "fetch('./unrelated.js').then(async response=>({status:response.status,text:await response.text()}))",
    );
    assert_eq!(unrelated.get("status"), Some(&json!(403)), "{unrelated}");

    app.click_button("Close environment panel");
    let prompt = "Strict local browser grant scenario: open user-preview/index.html without declaring assets.";
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![
                call("browser", aiden_json::json!({})),
                call(
                    "browser_open",
                    aiden_json::json!({ "path": "user-preview/index.html", "reuseExistingTab": false }),
                ),
            ],
            final_text: "The strict local preview is open.".to_owned(),
        })
        .expect("enqueue the strict scenario");
    app.send_with_button(prompt);
    app.wait_for_reply("The strict local preview is open.");
    let state = scenario.state();
    assert_eq!(state.error, None);
    assert!(state.completed);
    let agent_tab = tabs(&app).into_iter().find(|t| t.id != user_tab.id).expect("the agent's tab");
    assert_ne!(origin(&agent_tab.url), origin(&user_tab.url));
    let agent_id = agent_tab.id.clone();
    app.wait_until("the agent's page loads", move |a| {
        evaluate(a, &agent_id, "document.readyState") == json!("complete")
    });
    assert_eq!(evaluate(&app, &agent_tab.id, CONTENT), json!({ "color": "rgb(0, 0, 0)", "message": Value::Null }));
    let service = Arc::clone(&app.h.state().services.browser);
    let workspace = ws(&app);
    service.close_tab(&workspace, &agent_tab.id).expect("close the agent tab");
    service.close_tab(&workspace, &user_tab.id).expect("close the user tab");
}
