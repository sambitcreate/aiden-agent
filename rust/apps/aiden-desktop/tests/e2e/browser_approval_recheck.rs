//! Rust-only (no TS e2e twin; `main/services/browser/approval.ts` + `llm-client.ts` beforeEffect):
//! a browser page action the person approves runs only on the page the card named. The real
//! bundled engine serves a loopback page; a reload between Ask and Allow refuses the call with
//! `BrowserApprovalExpiredError` ("page navigated"), and an untouched page runs it.

use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_json::{Object, json};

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

/// A loopback page titled "Approval fixture"; every request gets the same document.
fn spawn_page_server() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().expect("addr").port();
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let mut buf = [0u8; 2048];
            drop(stream.read(&mut buf));
            let body = "<!doctype html><title>Approval fixture</title><body><p>fixture</p></body>";
            drop(stream.write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            ));
        }
    });
    port
}

fn evaluate(tab_id: &str, expression: &str) -> ScriptedCall {
    let mut o = Object::new();
    o.insert("tabId", json!(tab_id));
    o.insert("expression", json!(expression));
    ScriptedCall { name: "browser_evaluate".to_owned(), arguments: o }
}

/// The `browser` gateway: browser tools are declared only after it succeeds (`browserDiscovery`).
fn gateway() -> ScriptedCall {
    ScriptedCall { name: "browser".to_owned(), arguments: Object::new() }
}

fn page_title(app: &AppHarness, tab_id: &str) -> String {
    let value = app.h.state().services.browser.engine().interact(
        tab_id,
        "evaluate",
        serde_json::json!({ "expression": "document.title" }),
    );
    value.ok().and_then(|v| v.get("value").and_then(serde_json::Value::as_str).map(str::to_owned)).unwrap_or_default()
}

#[cfg(target_os = "macos")]
#[test]
fn a_reload_between_ask_and_allow_refuses_the_approved_browser_action() {
    let port = spawn_page_server();
    let url = format!("http://127.0.0.1:{port}/");
    let mut app =
        AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace").with_workspace_permission("ask"));
    app.finish_lm_studio_onboarding();
    let engine = std::sync::Arc::new(
        aiden_browser::engine::SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral(),
    );
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(engine));
    let ws = app.h.state().active_browser_workspace_id();
    let tab_id = app
        .h
        .state()
        .services
        .browser
        .create_tab(aiden_browser::engine::UserAction::explicit(), &ws, Some(&url), None, None, true)
        .expect("open the loopback page")
        .tab_id
        .expect("tab id");
    assert!(
        app.try_wait_until(30_000, &|a| page_title(a, &tab_id) == "Approval fixture"),
        "the real engine loads the loopback page"
    );

    // 1. Ask, then the page reloads before Allow: the call is refused and never runs.
    let prompt = "Rename the page title.";
    let handle = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![gateway(), evaluate(&tab_id, "document.title = 'renamed'")],
            final_text: "Stopped, the page changed.".to_owned(),
        })
        .expect("enqueue the reload scenario");
    app.send(prompt);
    app.wait_until("the browser action's card", |a| a.button("Deny").is_some());
    assert!(app.has_text_containing("Run JavaScript in Aiden's browser page"), "the card names the action");
    assert!(app.has_text_containing(&url), "the card names the page it acts on");
    app.h
        .state()
        .services
        .browser
        .history_tab(&ws, &tab_id, aiden_browser::engine::BrowserHistoryStep::Reload { ignore_cache: false })
        .expect("reload the page");
    app.click_button("Allow once");
    app.wait_for_reply("Stopped, the page changed.");
    let (_, result) = handle.state().results.last().cloned().expect("the model heard the refusal");
    let result = aiden_json::to_string(&result);
    assert!(
        result.contains(
            "The browser page or action changed while approval was pending (page navigated). Inspect the current page and ask again."
        ),
        "{result}"
    );
    assert_eq!(page_title(&app, &tab_id), "Approval fixture", "the refused script never ran");

    // 2. The same action on an untouched page runs after Allow.
    let prompt = "Rename the page title again.";
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![gateway(), evaluate(&tab_id, "document.title = 'renamed'")],
            final_text: "Renamed it.".to_owned(),
        })
        .expect("enqueue the allowed scenario");
    app.send(prompt);
    app.wait_until("the second card", |a| a.button("Deny").is_some());
    app.click_button("Allow once");
    app.wait_for_reply("Renamed it.");
    assert_eq!(page_title(&app, &tab_id), "renamed", "the approved script ran on the approved page");
}

/// rust-only (main keeps `browserActionApprovals` in the generation, llm-client.ts): some providers
/// use the same call ids in every chat and reply, so what one turn's card allowed says nothing
/// about another turn's call
#[test]
fn an_approved_browser_action_belongs_to_the_turn_that_asked() {
    use aiden_browser::engine::{BrowserHistoryStep, UserAction};
    use aiden_browser::tools::{BrowserAbortSignal, BrowserToolPort as _};
    use aiden_desktop::browser_tool_port::{
        DesktopBrowserToolPort, prepare_browser_action_approval, register_approval_browser, start_browser_review,
    };
    use std::sync::Arc;

    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app.h.update(|s, _| {
        s.services.browser.set_engine_for_tests(Arc::new(crate::browser_floating::OfflineEngine));
    });
    let ws = app.state().active_browser_workspace_id();
    let browser = Arc::clone(&app.state().services.browser);
    let workspaces = Arc::clone(&app.state().services.chat_workspaces);
    for chat in ["one", "two"] {
        workspaces.lock().unwrap().insert(chat.to_owned(), (ws.clone(), app.workspace_dir().to_path_buf()));
    }
    register_approval_browser(&workspaces, &browser);
    let turn = |chat: &str| {
        DesktopBrowserToolPort::new(Arc::clone(&browser), None, ws.clone(), chat.to_owned()).for_running_turn()
    };
    let tab = browser
        .create_tab(UserAction::explicit(), &ws, Some("https://first.invalid/"), None, None, true)
        .expect("a page")
        .tab_id
        .expect("its tab");
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
    let evaluate = |port: &DesktopBrowserToolPort| {
        let command = serde_json::json!({ "action": "evaluate", "tabId": tab, "expression": "1" });
        runtime.block_on(port.command(command, &BrowserAbortSignal::new(), "call_1")).map(|_| ())
    };
    let args = json!({ "tabId": tab.as_str(), "expression": "1" }).as_object().cloned().expect("arguments");
    let allow = |chat: &str| {
        start_browser_review(&workspaces, chat, "call_1");
        prepare_browser_action_approval(&workspaces, chat, "call_1", "browser_evaluate", &args).expect("a card")
    };

    let (one, two) = (turn("one"), turn("two"));
    allow("one");
    assert_eq!(evaluate(&one), Ok(()), "the page is the approved one");
    // The engine answers a reload with another address.
    browser.history_tab(&ws, &tab, BrowserHistoryStep::Reload { ignore_cache: false }).expect("the page changes");
    let refused = evaluate(&one).expect_err("the approved page is gone");
    assert!(refused.contains("page navigated"), "{refused}");
    assert_eq!(evaluate(&two), Ok(()), "the other chat's call with that id was never asked about");

    let next = turn("one");
    assert_eq!(evaluate(&next), Ok(()), "nor was the next reply's");
    allow("one");
    assert_eq!(evaluate(&next), Ok(()));
    assert!(evaluate(&one).is_err(), "a new card changes nothing for the turn before it");
}
