//! port-of: tests/e2e/browser-agent.spec.ts
//!
//! A real agent generation drives the bundled CEF engine (`SidecarBrowserEngine::with_binary`,
//! ephemeral profile) against loopback pages served by the test, through the app's own browser
//! tools (`turns/tools.rs` → `DesktopBrowserToolPort` → `BrowserService`). TS reads the guest with
//! `webContents.executeJavaScript`; Rust reads the same page through the engine's `evaluate`.

use aiden_e2e::{AppHarness, E2E_WORKSPACE_ID, Options};
use aiden_fake_provider::{ScriptedCall, ToolScenario};
use aiden_json::{Object, Value, json};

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

/// A loopback server that answers every request with `body`.
fn spawn_page_server(body: &'static str) -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().expect("addr").port();
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            drop(stream.set_nonblocking(false));
            let mut buf = [0u8; 4096];
            drop(stream.read(&mut buf));
            drop(stream.write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            ));
        }
    });
    port
}

fn call(name: &str, args: Value) -> ScriptedCall {
    ScriptedCall { name: name.to_owned(), arguments: args.as_object().cloned().unwrap_or_else(Object::new) }
}

fn launch(permission: &str) -> AppHarness {
    let mut app = AppHarness::launch(
        Options::default().with_workspace("Aiden E2E workspace").with_workspace_permission(permission),
    );
    app.finish_lm_studio_onboarding();
    let engine = std::sync::Arc::new(
        aiden_browser::engine::SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral(),
    );
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(engine));
    app
}

/// `#environment-browser-panel` is visible: the Environment panel is open on its Browser tab.
fn browser_panel_visible(app: &AppHarness) -> bool {
    app.role("complementary", "Environment work surface").is_some()
        && app.state().environment_ui.tools_open
        && app.state().environment_ui.active_tab == aiden_desktop::environment_ui::EnvironmentTab::Browser
}

/// The real page's own state, read in the shared tab (TS `guest.executeJavaScript`).
fn page_eval(app: &AppHarness, url: &str, expression: &str) -> serde_json::Value {
    let state = app.h.state().services.browser.get_state(E2E_WORKSPACE_ID);
    let tab = state.tabs.iter().find(|t| t.url == url).expect("the browser guest for the fixture");
    let value = app
        .h
        .state()
        .services
        .browser
        .engine()
        .interact(&tab.id, "evaluate", serde_json::json!({ "expression": expression }))
        .expect("evaluate in the guest");
    value.get("value").cloned().unwrap_or(serde_json::Value::Null)
}

/// Browser tool names a captured provider request offered.
fn browser_tool_names(body: &Value) -> Vec<String> {
    body.get("tools")
        .and_then(Value::as_array)
        .map(|tools| {
            tools
                .iter()
                .filter_map(|t| t.get("function").and_then(|f| f.get("name")).and_then(Value::as_str))
                .filter(|name| name.starts_with("browser"))
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn offers_tool(body: &Value, name: &str) -> bool {
    body.get("tools").and_then(Value::as_array).is_some_and(|tools| {
        tools.iter().any(|t| t.get("function").and_then(|f| f.get("name")).and_then(Value::as_str) == Some(name))
    })
}

fn result_text(state: &aiden_fake_provider::ToolScenarioState, index: usize) -> String {
    state.results.get(index).map(|(_, content)| aiden_json::to_string(content)).unwrap_or_default()
}

/// ts: a real agent generation opens the closed Environment browser and edits the user's same page
#[cfg(target_os = "macos")]
#[test]
fn a_real_agent_generation_opens_the_closed_environment_browser_and_edits_the_user_s_same_page() {
    let port = spawn_page_server(
        "<!doctype html><html><head><title>Agent browser fixture</title></head><body><h1>Shared browser agent test</h1><label>Name<input aria-label=\"Name\" id=\"name\"></label><button onclick=\"document.querySelector('#result').textContent='Saved '+document.querySelector('#name').value\">Save settings</button><p id=\"result\">Ready</p></body></html>",
    );
    let url = format!("http://127.0.0.1:{port}/");
    let mut app = launch("full");
    assert!(!browser_panel_visible(&app), "the Environment browser starts closed");
    let prompt = "Browser integration scenario: enter Aiden agent and save my settings.";
    let calls = vec![
        call("browser", json!({})),
        call("browser_open", json!({ "open": true })),
        call("browser_navigate", json!({ "url": url.clone(), "readiness": "load" })),
        call("browser_snapshot", json!({ "includeImage": false })),
        call("browser_type", json!({ "locator": "role=textbox[name='Name']", "text": "Aiden agent", "clear": true })),
        call("browser_click", json!({ "locator": "role=button[name='Save settings']" })),
        call("browser_wait_for", json!({ "text": "Saved Aiden agent" })),
        call("browser_snapshot", json!({ "includeImage": false })),
    ];
    let names: Vec<String> = calls.iter().map(|c| c.name.clone()).collect();
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls,
            final_text: "Browser integration completed on your page.".to_owned(),
        })
        .expect("enqueue the browser scenario");
    app.send_with_button(prompt);
    app.wait_for_reply("Browser integration completed on your page.");
    let state = scenario.state();
    assert_eq!(state.error, None);
    assert!(state.completed);
    assert_eq!(state.issued_tool_names, names);
    let requests: Vec<Value> =
        app.provider.requests().into_iter().map(|r| r.body).filter(|body| offers_tool(body, "browser")).collect();
    assert_eq!(requests.first().map(browser_tool_names), Some(vec!["browser".to_owned()]));
    assert!(requests.get(1).is_some_and(|body| offers_tool(body, "browser_snapshot")));
    assert!(result_text(&state, 3).contains("Shared browser agent test"), "{}", result_text(&state, 3));
    assert!(result_text(&state, 7).contains("Saved Aiden agent"), "{}", result_text(&state, 7));
    app.wait_until("the Environment browser opens", browser_panel_visible);

    // The shown tab is the very tab the model drove.
    let browser = app.h.state().services.browser.get_state(E2E_WORKSPACE_ID);
    assert_eq!(browser.tabs.len(), 1);
    assert_eq!(browser.tabs[0].url, url);
    assert_eq!(browser.tabs[0].title, "Agent browser fixture");
    assert_eq!(browser.active_tab_id.as_deref(), Some(browser.tabs[0].id.as_str()));

    app.h.update(|s, _| {
        s.services.browser.set_agent_access(E2E_WORKSPACE_ID, aiden_browser::types::BrowserAgentAccessOverride::Off);
    });
    app.click_button("Close environment panel");
    let request_start = app.provider.requests().len();
    let disabled_prompt = "Confirm browser tools are disabled for this workspace.";
    let disabled = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: disabled_prompt.to_owned(),
            calls: Vec::new(),
            final_text: "Browser tools are disabled.".to_owned(),
        })
        .expect("enqueue the disabled scenario");
    app.send_with_button(disabled_prompt);
    app.wait_for_reply("Browser tools are disabled.");
    assert!(disabled.state().completed);
    let disabled_requests: Vec<Value> = app.provider.requests()[request_start..]
        .iter()
        .map(|r| r.body.clone())
        .filter(|body| body.get("tools").and_then(Value::as_array).is_some_and(|t| !t.is_empty()))
        .collect();
    assert!(!disabled_requests.is_empty());
    assert!(disabled_requests.iter().all(|body| browser_tool_names(body).is_empty()));
}

/// ts: Ask holds a mutating browser tool until the user allows that action
#[cfg(target_os = "macos")]
#[test]
fn ask_holds_a_mutating_browser_tool_until_the_user_allows_that_action() {
    let port = spawn_page_server(
        "<!doctype html><title>Browser approval fixture</title><button onclick=\"window.approvalClicks=(window.approvalClicks||0)+1;document.querySelector('#result').textContent='Approved change'\">Apply change</button><p id=\"result\">Unchanged</p>",
    );
    let url = format!("http://127.0.0.1:{port}/");
    let mut app = launch("full");
    // The seeded workspace was Full access, which reads as a customized Never ask.
    app.click_starting("button", "Approvals: Never ask");
    app.click_role("radio", "Approvals: Ask");
    app.wait_until("the Approvals chip closes on Ask", |a| {
        a.starting_with("button", "Approvals: Ask.")
            .is_some_and(|b| !a.has_state("button", b.name().unwrap_or_default(), "expanded"))
    });

    let prompt = format!("Browser approval scenario: open {url} and apply the change after I review it.");
    let calls = vec![
        call("browser", json!({})),
        call("browser_open", json!({ "open": true })),
        call("browser_navigate", json!({ "url": url.clone(), "readiness": "load" })),
        call("browser_snapshot", json!({ "includeImage": false })),
        call("browser_click", json!({ "locator": "role=button[name='Apply change']" })),
        call("browser_wait_for", json!({ "text": "Approved change" })),
        call("browser_snapshot", json!({ "includeImage": false })),
    ];
    let names: Vec<String> = calls.iter().map(|c| c.name.clone()).collect();
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.clone(),
            calls,
            final_text: "The approved browser change is complete.".to_owned(),
        })
        .expect("enqueue the approval scenario");
    app.send_with_button(&prompt);
    app.wait_until("Allow once", |a| a.button("Allow once").is_some());
    assert!(app.has_text_containing("Click an element in Aiden's browser"), "the card names the browser action");
    assert_eq!(scenario.state().issued_tool_names, names[..5].to_vec());
    assert!(!scenario.state().completed);
    // The shared page is untouched while the card waits.
    assert_eq!(
        page_eval(
            &app,
            &url,
            "({text:document.querySelector('#result').textContent, clicks:window.approvalClicks||0})"
        ),
        serde_json::json!({ "text": "Unchanged", "clicks": 0 })
    );
    if app.button("Close environment panel").is_some() {
        app.click_button("Close environment panel");
    }
    app.click_button("Allow once");
    app.wait_for_reply("The approved browser change is complete.");
    let state = scenario.state();
    assert_eq!(state.error, None);
    assert!(state.completed);
    assert_eq!(state.issued_tool_names, names);
    assert_eq!(
        page_eval(
            &app,
            &url,
            "({text:document.querySelector('#result').textContent, clicks:window.approvalClicks||0})"
        ),
        serde_json::json!({ "text": "Approved change", "clicks": 1 }),
        "{:?}",
        state.results
    );
    assert!(result_text(&state, 6).contains("Approved change"));
}

/// ts: browser approval expires when the same tab reloads before Allow once
#[cfg(target_os = "macos")]
#[test]
fn browser_approval_expires_when_the_same_tab_reloads_before_allow_once() {
    let port = spawn_page_server(
        "<!doctype html><title>Stale browser approval</title><button onclick=\"window.clicks=(window.clicks||0)+1\">Save</button>",
    );
    let url = format!("http://127.0.0.1:{port}/");
    let mut app = launch("full");
    app.click_starting("button", "Approvals: Never ask");
    app.click_role("radio", "Approvals: Ask");
    let prompt = "Test stale approval on a reloaded browser page.";
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![
                call("browser", json!({})),
                call("browser_open", json!({ "url": url.clone() })),
                call("browser_wait_for", json!({ "text": "Save" })),
                call("browser_click", json!({ "locator": "role=button[name='Save']" })),
            ],
            final_text: "Stale approval check finished.".to_owned(),
        })
        .expect("enqueue the stale scenario");
    app.send_with_button(prompt);
    app.wait_until("Allow once", |a| a.button("Allow once").is_some());
    // The guest itself reloads the same URL (TS `guest.loadURL(url)`).
    let tab_id = {
        let state = app.h.state().services.browser.get_state(E2E_WORKSPACE_ID);
        state.tabs.iter().find(|t| t.url == url).map(|t| t.id.clone()).expect("the browser guest")
    };
    app.h.state().services.browser.navigate_tab(E2E_WORKSPACE_ID, &tab_id, &url).expect("reload the guest");
    if app.button("Close environment panel").is_some() {
        app.click_button("Close environment panel");
    }
    app.click_button("Allow once");
    app.wait_for_reply("Stale approval check finished.");
    let state = scenario.state();
    assert_eq!(state.error, None);
    assert!(result_text(&state, 3).contains("changed while approval was pending"), "{}", result_text(&state, 3));
    assert_eq!(page_eval(&app, &url, "window.clicks||0"), serde_json::json!(0));
}

/// Whether a loopback listener still accepts connections at `url` (TS `fetch(rawUrl)`).
fn preview_listening(url: &str) -> bool {
    let parsed = url::Url::parse(url).expect("preview URL");
    let addr = format!("{}:{}", parsed.host_str().unwrap_or_default(), parsed.port().unwrap_or(80));
    let Ok(mut stream) = std::net::TcpStream::connect(&addr) else { return false };
    use std::io::{Read, Write};
    let path = &url[parsed.origin().ascii_serialization().len()..];
    drop(stream.set_read_timeout(Some(std::time::Duration::from_secs(5))));
    if stream.write_all(format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n").as_bytes()).is_err()
    {
        return false;
    }
    let mut head = [0u8; 12];
    stream.read_exact(&mut head).is_ok() && head.starts_with(b"HTTP/1.1 2")
}

/// ts: agent local-file preview requests exact approval and releases its listener after the final tab
#[cfg(target_os = "macos")]
#[test]
fn agent_local_file_preview_requests_exact_approval_and_releases_its_listener_after_the_final_tab() {
    let root = tempfile::Builder::new().prefix("aiden-browser-agent-preview-").tempdir().expect("temp root");
    let path = root.path().join("index.html");
    let asset = root.path().join("style.css");
    std::fs::write(
        &path,
        "<!doctype html><title>Approved local preview</title><link rel=\"stylesheet\" href=\"style.css\"><h1>Exact local document</h1>",
    )
    .expect("write the document");
    std::fs::write(&asset, "h1{color:rgb(12,34,56)}").expect("write the stylesheet");
    let (path, asset) = (path.to_string_lossy().into_owned(), asset.to_string_lossy().into_owned());

    let mut app = launch("full");
    let prompt = "Preview this exact temporary document with its stylesheet.";
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![
                call("browser", json!({})),
                call("browser_open", json!({ "path": path.clone(), "assetPaths": [asset.clone()], "open": true })),
                call("browser_snapshot", json!({ "includeImage": false })),
            ],
            final_text: "The managed preview is ready.".to_owned(),
        })
        .expect("enqueue the preview scenario");
    app.send_with_button(prompt);
    app.wait_until("Allow once", |a| a.button("Allow once").is_some());
    assert!(app.has_text_containing("Open this exact local document and its listed assets"));
    assert_eq!(scenario.state().issued_tool_names, vec!["browser".to_owned(), "browser_open".to_owned()]);
    // ⌘↩ (Ctrl+Enter off the Mac) allows once from the empty message box.
    app.h.focus(aiden_desktop::view::COMPOSER_INPUT_KEY);
    app.press("mod+Enter");
    app.wait_for_reply("The managed preview is ready.");
    let state = scenario.state();
    assert_eq!(state.error, None);
    assert!(result_text(&state, 2).contains("Exact local document"), "{}", result_text(&state, 2));
    let all_results = state.results.iter().map(|(_, c)| aiden_json::to_string(c)).collect::<Vec<_>>().join("\n");
    assert!(!all_results.contains("aiden_preview_token"));

    let browser = app.h.state().services.browser.clone();
    let preview_tab = |browser: &aiden_browser::engine::BrowserService| {
        browser.get_state(E2E_WORKSPACE_ID).tabs.into_iter().find(|t| t.title == "Approved local preview")
    };
    let first = preview_tab(&browser).expect("Preview guest missing");
    let color = browser
        .engine()
        .interact(
            &first.id,
            "evaluate",
            serde_json::json!({ "expression": "getComputedStyle(document.querySelector('h1')).color" }),
        )
        .expect("evaluate in the guest");
    assert_eq!(color.get("value"), Some(&serde_json::json!("rgb(12, 34, 56)")), "Approved asset did not load");
    // `guest.getURL()`: the page's own URL (the state's `tab.url` is the display URL, without the
    // preview capability, as `browserDisplayUrl` makes it in TS).
    let raw_url = browser
        .engine()
        .interact(&first.id, "evaluate", serde_json::json!({ "expression": "location.href" }))
        .expect("read the guest URL")
        .get("value")
        .and_then(serde_json::Value::as_str)
        .expect("the guest URL")
        .to_owned();
    assert_eq!(url::Url::parse(&raw_url).expect("raw URL").host_str(), Some("127.0.0.1"));

    let second = browser
        .create_tab(aiden_browser::engine::UserAction::explicit(), E2E_WORKSPACE_ID, Some(&raw_url), None, None, true)
        .expect("create")
        .tab_id
        .expect("second tab");
    app.wait_until("two preview guests", |_| {
        browser.get_state(E2E_WORKSPACE_ID).tabs.iter().filter(|t| t.title == "Approved local preview").count() == 2
    });
    browser.close_tab(E2E_WORKSPACE_ID, &first.id).expect("close the first tab");
    assert!(preview_listening(&raw_url), "the listener stays while a tab still shows it");
    browser.close_tab(E2E_WORKSPACE_ID, &second).expect("close the second tab");
    let watch = aiden_e2e::Stopwatch::start();
    while preview_listening(&raw_url) {
        assert!(!watch.passed(std::time::Duration::from_secs(6)), "the listener closes after the final tab");
        aiden_e2e::pause(std::time::Duration::from_millis(100));
    }
    assert!(std::fs::read_to_string(&path).expect("the document").contains("Exact local document"));
}

/// rust-only: a chat closes the tab it opened, and names any other
#[cfg(target_os = "macos")]
#[test]
fn a_chat_closes_only_the_tab_it_opened_without_naming_it() {
    let port = spawn_page_server("<!doctype html><title>Tab fixture</title><p>Hello</p>");
    let url = format!("http://127.0.0.1:{port}/");
    let mut app = launch("full");
    let tabs = |app: &AppHarness| app.state().services.browser.get_state(E2E_WORKSPACE_ID).tabs;
    let run = |app: &mut AppHarness, prompt: &str, mut calls: Vec<ScriptedCall>| {
        // Every turn loads the browser tools first.
        calls.insert(0, call("browser", json!({})));
        let done = format!("Done with: {prompt}");
        let scenario = app
            .provider
            .enqueue_tool_scenario(ToolScenario { prompt: prompt.to_owned(), calls, final_text: done.clone() })
            .expect("enqueue the reply");
        // An open panel floats over the composer in a window this wide.
        if app.button("Close environment panel").is_some() {
            app.click_button("Close environment panel");
        }
        app.send_with_button(prompt);
        app.wait_for_reply(&done);
        assert_eq!(scenario.state().error, None);
        scenario.state()
    };
    let opened = run(
        &mut app,
        "Tabs: open one.",
        vec![
            call("browser_open", json!({ "open": true })),
            call("browser_navigate", json!({ "url": url, "readiness": "load" })),
        ],
    );
    assert_eq!(tabs(&app).len(), 1, "{:?}", opened.results);

    // Another turn did not open that tab, so it must name it.
    let kept = run(&mut app, "Tabs: close one.", vec![call("browser_close", json!({}))]);
    assert_eq!(tabs(&app).len(), 1, "{:?}", kept.results);
    let id = tabs(&app)[0].id.clone();
    let closed = run(&mut app, "Tabs: close that one.", vec![call("browser_close", json!({ "tabId": id }))]);
    assert_eq!(tabs(&app).len(), 0, "{:?}", closed.results);

    let own = vec![
        call("browser_open", json!({ "open": true })),
        call("browser_navigate", json!({ "url": url, "readiness": "load" })),
        call("browser_close", json!({})),
    ];
    let own = run(&mut app, "Tabs: open and close one.", own);
    assert_eq!(tabs(&app).len(), 0, "{:?}", own.results);
}
