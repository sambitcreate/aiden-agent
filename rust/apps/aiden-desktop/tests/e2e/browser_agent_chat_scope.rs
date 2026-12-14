//! Rust-only e2e (no TS spec twin; `llm-client.ts` `port.getState: () => browserService.getState(workspace.id, params.chatId)`
//! and `service.ts` `getState` → `chatBrowserState`).
//!
//! An agent's browser tools see only its own chat's tabs (and the workspace's unowned ones). A tab
//! another chat owns is not listed, not the default tab, and an explicit `tabId` for it fails with
//! TS's "does not belong" error instead of reading the page. Real CEF engine, loopback page only.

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

fn result_text(state: &aiden_fake_provider::ToolScenarioState, index: usize) -> String {
    state.results.get(index).map(|(_, content)| aiden_json::to_string(content)).unwrap_or_default()
}

#[cfg(target_os = "macos")]
#[test]
fn an_agent_cannot_list_default_to_or_snapshot_another_chat_s_browser_tab() {
    let port = spawn_page_server(
        "<!doctype html><html><head><title>Other chat private inbox</title></head><body><h1>OTHER-CHAT-SECRET-MAIL</h1></body></html>",
    );
    let url = format!("http://127.0.0.1:{port}/inbox");
    let mut app =
        AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace").with_workspace_permission("full"));
    app.finish_lm_studio_onboarding();
    let engine = std::sync::Arc::new(
        aiden_browser::engine::SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral(),
    );
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(engine));

    // Chat B's agent opened its inbox: a tab chat B owns, and the workspace's active tab.
    let browser = app.h.state().services.browser.clone();
    let other_tab = browser
        .create_tab(
            aiden_browser::engine::UserAction::explicit(),
            E2E_WORKSPACE_ID,
            Some(&url),
            None,
            Some("other-chat-b"),
            true,
        )
        .expect("create chat B's tab")
        .tab_id
        .expect("chat B's tab id");
    app.wait_until("chat B's page loads", |_| {
        browser
            .get_state(E2E_WORKSPACE_ID)
            .tabs
            .iter()
            .any(|t| t.id == other_tab && t.title == "Other chat private inbox" && !t.loading)
    });
    assert_eq!(browser.get_state(E2E_WORKSPACE_ID).active_tab_id.as_deref(), Some(other_tab.as_str()));

    // Chat A's agent asks for the status, a default snapshot, and chat B's tab by id.
    let prompt = "Chat scope scenario: tell me what the browser shows.";
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![
                call("browser", json!({})),
                call("browser_status", json!({})),
                call("browser_snapshot", json!({ "includeImage": false })),
                call("browser_snapshot", json!({ "tabId": other_tab.clone(), "includeImage": false })),
            ],
            final_text: "Chat scope check finished.".to_owned(),
        })
        .expect("enqueue the chat scope scenario");
    app.send_with_button(prompt);
    app.wait_for_reply("Chat scope check finished.");
    let state = scenario.state();
    assert_eq!(state.error, None);
    assert!(state.completed);
    for index in 1..=3 {
        let text = result_text(&state, index);
        assert!(!text.contains("OTHER-CHAT-SECRET-MAIL"), "result {index} read chat B's page: {text}");
        assert!(!text.contains("Other chat private inbox"), "result {index} named chat B's tab: {text}");
        assert!(!text.contains(&url), "result {index} named chat B's URL: {text}");
    }
    let status = result_text(&state, 1);
    assert!(!status.contains(&other_tab), "the status defaults to chat B's tab: {status}");
    assert!(
        result_text(&state, 3).contains("The selected browser tab does not belong to this workspace or was closed."),
        "{}",
        result_text(&state, 3)
    );
    // Chat B's page is untouched and still its own.
    let after = browser.get_state(E2E_WORKSPACE_ID);
    let tab = after.tabs.iter().find(|t| t.id == other_tab).expect("chat B's tab stays open");
    assert_eq!(tab.presentation_chat_id.as_deref(), Some("other-chat-b"));
}
