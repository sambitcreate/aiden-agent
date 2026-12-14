//! port-of: renderer/components/browser-panel.test.tsx
//!
//! "an in-flight A -> B restore cannot activate B or hide A after a rapid return to A". In React,
//! BrowserPanel records a fresh `presentation_intent` for the chat it shows and dispatches
//! `restore_selection` for that chat's remembered tab with the intent; a restore still in flight
//! for the chat the person already left carries an older intent, and main refuses it
//! (`canAdmitRestoreSelection`). Here the real app switches between two chats, each with its own
//! page on the bundled CEF engine; after A -> B -> A, B's restore arriving late (same previous
//! tab, B's own chat, B's intent) is refused: A stays the active page and the strip still selects
//! it, and the switches themselves restore each chat's page.

#![cfg(target_os = "macos")]

use std::sync::Arc;

use aiden_browser::engine::SidecarBrowserEngine;
use aiden_e2e::{AppHarness, Options};
use aiden_json::{Value, json};
use aiden_shell::top_bar::ENVIRONMENT_TOGGLE_KEY;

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

/// `/a` and `/b` are titled "Page A" and "Page B".
fn spawn_site() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().expect("addr").port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            std::thread::spawn(move || {
                use std::io::{Read, Write};
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let request = String::from_utf8_lossy(&buf[..n]);
                let path = request.split_whitespace().nth(1).unwrap_or("/").to_owned();
                let body = match path.as_str() {
                    "/a" => "<!doctype html><title>Page A</title><h1>A</h1>",
                    "/b" => "<!doctype html><title>Page B</title><h1>B</h1>",
                    _ => "",
                };
                let status = if body.is_empty() { "404 Not Found" } else { "200 OK" };
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                drop(stream.write_all(head.as_bytes()));
                drop(stream.write_all(body.as_bytes()));
            });
        }
    });
    port
}

fn create_persisted_chat(app: &mut AppHarness, title: &str) -> String {
    std::fs::create_dir_all(app.paths().user_data.join("chats")).expect("create chats dir");
    let mut chat_id = String::new();
    app.h.update(|s, _| {
        let ws_id =
            s.workspaces.iter().find(|w| !w.no_workspace).map(|w| w.id.clone()).unwrap_or_else(|| "default".to_owned());
        let chat = s
            .services
            .chats
            .create(aiden_chats::NewChat {
                title: Some(title.to_owned()),
                workspace_id: Some(ws_id),
                ..Default::default()
            })
            .expect("create chat");
        let id = chat.get("id").and_then(Value::as_str).expect("chat id").to_owned();
        let now = s.env.clock.now_ms() as f64;
        s.services
            .chats
            .append_message(
                &id,
                &json!({ "id": format!("u-{id}"), "role": "user", "content": format!("Hello from {title}"), "createdAt": now }),
                aiden_chats::AppendMeta::default(),
            )
            .expect("append the seeded message");
        chat_id = id;
        s.reload_chats();
        s.sync();
    });
    chat_id
}

fn open_chat(app: &mut AppHarness, title: &str, chat_id: &str) {
    app.click_button(title);
    let id = chat_id.to_owned();
    app.wait_until("the chat to open", move |a| a.h.state().open_chat_id() == Some(id.as_str()));
}

fn active_tab(app: &AppHarness) -> Option<String> {
    let ws = app.h.state().active_browser_workspace_id();
    app.h.state().services.browser.get_state(&ws).active_tab_id
}

/// Opens `url` from a link in the open chat (link opening: Browser), as the person's new tab.
fn open_page_in_chat(app: &mut AppHarness, url: String) -> String {
    app.h.update(|s, tx| {
        let ws = s.active_browser_workspace_id();
        let chat = s.active_browser_chat_id();
        s.open_link_in_browser(&ws, &url, chat.as_deref(), tx).expect("open the loopback page");
    });
    app.pump();
    active_tab(app).expect("the new tab is active")
}

fn selected_browser_tab(app: &AppHarness) -> Option<String> {
    ["Page A", "Page B"].into_iter().find(|name| app.has_state("tab", name, "selected")).map(str::to_owned)
}

/// ts: an in-flight A -> B restore cannot activate B or hide A after a rapid return to A
#[test]
fn an_in_flight_a_to_b_restore_cannot_activate_b_or_hide_a_after_a_rapid_return_to_a() {
    let port = spawn_site();
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    let engine = Arc::new(SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral());
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(engine));
    let chat_a = create_persisted_chat(&mut app, "Chat A");
    let chat_b = create_persisted_chat(&mut app, "Chat B");

    open_chat(&mut app, "Chat A", &chat_a);
    let toggle = app.h.by_key(ENVIRONMENT_TOGGLE_KEY).expect("environment toggle button");
    app.h.click_node(&toggle);
    app.pump();
    let tab_a = open_page_in_chat(&mut app, format!("http://127.0.0.1:{port}/a"));
    app.wait_until("Page A in the strip", |a| selected_browser_tab(a).as_deref() == Some("Page A"));

    open_chat(&mut app, "Chat B", &chat_b);
    let tab_b = open_page_in_chat(&mut app, format!("http://127.0.0.1:{port}/b"));
    app.wait_until("Page B in the strip", |a| selected_browser_tab(a).as_deref() == Some("Page B"));

    // Returning to A restores A's remembered page; leaving again restores B's.
    open_chat(&mut app, "Chat A", &chat_a);
    app.wait_until("A's page restored", |a| selected_browser_tab(a).as_deref() == Some("Page A"));
    assert_eq!(active_tab(&app).as_deref(), Some(tab_a.as_str()));

    // Switch A -> B: B's restore carries the intent recorded for B (the panel's ref at dispatch).
    open_chat(&mut app, "Chat B", &chat_b);
    app.wait_until("B's page restored", |a| selected_browser_tab(a).as_deref() == Some("Page B"));
    let intent_b = app.h.state().browser.presentation_intent;
    assert!(intent_b > 0, "showing a chat records a presentation intent");

    // Rapidly back to A: A's intent lands and A's page is restored.
    open_chat(&mut app, "Chat A", &chat_a);
    app.wait_until("A's page restored again", |a| selected_browser_tab(a).as_deref() == Some("Page A"));
    assert!(app.h.state().browser.presentation_intent > intent_b);

    // B's restore, still in flight from the A -> B switch, lands now: the active tab is still the
    // `previousTabId` it was dispatched with and the tab belongs to B's chat, but B's intent is
    // older than A's, so main refuses it.
    let (b, a, cb) = (tab_b.clone(), tab_a.clone(), chat_b.clone());
    app.h.update(move |s, _| {
        let ws = s.active_browser_workspace_id();
        let state = s.services.browser.restore_chat_selection(&ws, &b, Some(&a), Some(&cb), Some(intent_b));
        s.accept_browser_snapshot(state);
    });
    app.pump();
    assert_eq!(active_tab(&app).as_deref(), Some(tab_a.as_str()), "the stale restore cannot activate B");
    assert_eq!(selected_browser_tab(&app).as_deref(), Some("Page A"), "the stale restore cannot hide A");
    let ws = app.h.state().active_browser_workspace_id();
    let state = app.h.state().services.browser.get_state(&ws);
    let remembered = state.selected_tab_id_by_chat.unwrap_or_default();
    assert_eq!(remembered.get(&chat_a), Some(&tab_a));
    assert_eq!(remembered.get(&chat_b), Some(&tab_b));
}
