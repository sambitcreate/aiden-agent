//! port-of: tests/e2e/browser.spec.ts
//!
//! The local-document cases of the browser spec, through the real app and the real bundled CEF
//! engine (`SidecarBrowserEngine::with_binary`). Documents are served by the app's own
//! `BrowserFileService` loopback listeners; nothing touches the network.

use aiden_e2e::{AppHarness, Options, ToolScenario};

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

fn launch_with_engine() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    let engine = std::sync::Arc::new(
        aiden_browser::engine::SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral(),
    );
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(engine));
    app
}

fn tab_titles(app: &AppHarness) -> Vec<String> {
    let ws = app.h.state().active_browser_workspace_id();
    app.h.state().services.browser.get_state(&ws).tabs.iter().map(|t| t.title.clone()).collect()
}

fn click_link(app: &mut AppHarness, name: &str) {
    let link = app.role("link", name).unwrap_or_else(|| panic!("link {name}"));
    app.h.click_node(&link);
    app.pump();
}

fn close_panel(app: &mut AppHarness) {
    app.click_role("button", "Close environment panel");
}

/// ts: file links in an agent reply open in the Aiden browser and Files
#[cfg(target_os = "macos")]
#[test]
fn file_links_in_an_agent_reply_open_in_the_aiden_browser_and_files() {
    let mut app = launch_with_engine();
    let folder = app.workspace_dir().join("thermostat");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("index.html"), "<!doctype html><title>Thermostat preview</title><h1>Thermostat</h1>")
        .unwrap();
    std::fs::write(folder.join("style.css"), "h1 { color: tomato; }").unwrap();
    // Agents write file:// URLs, workspace-relative paths, and folder links.
    let index_url = url::Url::from_file_path(folder.join("index.html")).unwrap().to_string();
    let prompt = "Reply with links to the thermostat files.";
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![],
            final_text: format!(
                "Files: [index.html]({index_url}), [style.css](thermostat/style.css) and [the folder](thermostat/)."
            ),
        })
        .expect("enqueue link reply");
    app.send(prompt);
    app.wait_until("the index.html link", |a| a.role("link", "index.html").is_some());
    assert_eq!(scenario.state().error, None);
    // Let the reply's arrival scroll and layout settle so each click lands on the link's final spot.
    app.advance_clock(1000);

    click_link(&mut app, "index.html");
    app.wait_until("the local preview tab", |a| tab_titles(a).iter().any(|t| t == "Thermostat preview"));
    // The floating panel covers the transcript in the test window; close it before each next link.
    close_panel(&mut app);

    // The folder first: opening style.css would expand its parent on its own.
    click_link(&mut app, "the folder");
    app.wait_until("the thermostat folder expands", |a| {
        a.role("region", "Workspace files")
            .is_some_and(|tree| a.within(&tree.info.path, "button").iter().any(|b| b.name() == Some("thermostat")))
            && a.has_state("button", "thermostat", "expanded")
    });
    assert_eq!(app.h.focused().as_deref(), Some("file-row-thermostat"));
    close_panel(&mut app);

    click_link(&mut app, "style.css");
    app.wait_until("the style.css editor", |a| a.role("textbox", "Edit thermostat/style.css").is_some());
    assert_eq!(
        app.role("textbox", "Edit thermostat/style.css").unwrap().info.text.as_deref(),
        Some("h1 { color: tomato; }")
    );
}
