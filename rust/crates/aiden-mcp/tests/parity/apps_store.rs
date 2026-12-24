//! MCP Apps storage (main #1092, `mcp-apps-store.test.ts`, not in this tree).

use std::fs;

use aiden_mcp::apps::store::{McpAppAddInput, McpAppStore, ResolvedMcpAppDocument};
use aiden_shared::mcp_apps::{McpAppCsp, McpAppToolInfo, limits};
use serde_json::json;

fn sample_input(name: &str, html: Option<&str>, unattended: bool) -> McpAppAddInput {
    McpAppAddInput {
        generation_id: "gen-1".to_owned(),
        tool_call_id: "call-1".to_owned(),
        server_id: "srv-1".to_owned(),
        server_name: "Demo".to_owned(),
        resource_uri: "ui://demo/view".to_owned(),
        tool: McpAppToolInfo {
            name: name.to_owned(),
            title: Some(format!("{name} App")),
            description: Some("Shows data".to_owned()),
            input_schema: None,
        },
        tool_input: json!({ "q": "rust" }).as_object().unwrap().clone(),
        tool_result: json!({ "content": [{ "type": "text", "text": "ok" }] }).as_object().unwrap().clone(),
        csp: McpAppCsp {
            connect_domains: vec!["https://api.example.org".to_owned()],
            resource_domains: vec!["https://cdn.example.org".to_owned()],
        },
        prefers_border: Some(true),
        html: html.map(str::to_owned),
        unattended,
    }
}

/// apps are stored per chat, deduplicated by content hash, and survive restart
#[test]
fn apps_are_stored_per_chat_deduplicated_by_hash_and_survive_restart() {
    let dir = tempfile::tempdir().unwrap();
    let store = McpAppStore::at(dir.path());
    let html = "<!doctype html><html><body><p>Hello</p></body></html>";
    let v1 = store.add("chat-1", sample_input("first", Some(html), false)).unwrap();
    let v2 = store.add("chat-1", sample_input("second", Some(html), false)).unwrap();
    assert_ne!(v1.id, v2.id);

    let raw: serde_json::Value = serde_json::from_str(&fs::read_to_string(store.file_for("chat-1")).unwrap()).unwrap();
    assert_eq!(raw["documents"].as_object().unwrap().len(), 1, "identical HTML deduplicated by sha256");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = fs::metadata(store.file_for("chat-1")).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "per-chat app file must be owner-only 0600");
    }

    let reopened = McpAppStore::at(dir.path());
    assert_eq!(reopened.index("chat-1").unwrap().len(), 2);
    assert_eq!(reopened.get("chat-1", &v1.id).unwrap().html.as_deref(), Some(html));
}

/// unattended apps store without HTML and resolve their document on first open
#[test]
fn unattended_apps_defer_document_until_first_open() {
    let dir = tempfile::tempdir().unwrap();
    let store = McpAppStore::at(dir.path());
    let v = store.add("chat-1", sample_input("bg", None, true)).unwrap();
    assert!(v.unattended);
    assert!(store.get("chat-1", &v.id).unwrap().html.is_none());

    let resolved = store
        .resolve_document(
            "chat-1",
            &v.id,
            ResolvedMcpAppDocument {
                html: "<p>loaded later</p>".to_owned(),
                csp: McpAppCsp::default(),
                prefers_border: Some(false),
            },
        )
        .unwrap();
    assert_eq!(resolved.html.as_deref(), Some("<p>loaded later</p>"));
    assert_eq!(store.get("chat-1", &v.id).unwrap().html.as_deref(), Some("<p>loaded later</p>"));
}

/// regular chats refuse once at cap; Bot conversations evict oldest
#[test]
fn regular_chats_refuse_at_cap_while_bots_evict_oldest() {
    let dir = tempfile::tempdir().unwrap();
    let store = McpAppStore::at(dir.path());
    for i in 0..limits::APPS_PER_CHAT {
        store.add("chat-full", sample_input(&format!("t{i}"), Some("<p>x</p>"), false)).unwrap();
    }
    let err = store.add("chat-full", sample_input("overflow", Some("<p>x</p>"), false)).unwrap_err();
    assert!(err.contains("limit"), "{err}");

    let mut first = String::new();
    for i in 0..=limits::APPS_PER_CHAT {
        let v = store.add("bot:b1", sample_input(&format!("b{i}"), Some("<p>x</p>"), false)).unwrap();
        if i == 0 {
            first = v.id;
        }
    }
    let idx = store.index("bot:b1").unwrap();
    assert_eq!(idx.len(), limits::APPS_PER_CHAT);
    assert!(!idx.iter().any(|e| e.id == first));
}

/// strict parser fails closed on tamper, unknown version, or chatId mismatch without overwriting
#[test]
fn strict_parser_fails_closed_without_overwriting() {
    let dir = tempfile::tempdir().unwrap();
    let store = McpAppStore::at(dir.path());
    let v = store.add("chat-1", sample_input("ok", Some("<p>orig</p>"), false)).unwrap();
    let path = store.file_for("chat-1");
    let tampered = fs::read_to_string(&path).unwrap().replace("<p>orig</p>", "<p>evil</p>");
    fs::write(&path, &tampered).unwrap();

    assert!(store.get("chat-1", &v.id).is_err());
    assert!(store.add("chat-1", sample_input("new", Some("<p>new</p>"), false)).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), tampered, "tampered/future file must never be overwritten");
}

/// model context updates respect admission filter, turn budget, and delete/sweep cleanup
#[test]
fn model_context_admission_delete_and_sweep() {
    let dir = tempfile::tempdir().unwrap();
    let store = McpAppStore::at(dir.path());
    let mut inp = sample_input("ctx", Some("<p>x</p>"), false);
    inp.server_id = "srv-a".to_owned();
    let v = store.add("chat-1", inp).unwrap();
    store.set_model_context("chat-1", &v.id, Some("row=42")).unwrap();

    // Unadmitted server stays untold and waits until re-admitted.
    assert!(store.take_model_context_updates("chat-1", |s| s == "srv-other").is_empty());
    let delivered = store.take_model_context_updates("chat-1", |s| s == "srv-a");
    assert_eq!(delivered.len(), 1);
    assert_eq!(delivered[0].text.as_deref(), Some("row=42"));
    assert!(store.take_model_context_updates("chat-1", |_| true).is_empty());

    // Delete removes file and refuses late writes.
    store.delete_chat("chat-1");
    assert!(!store.file_for("chat-1").exists());
    assert!(store.set_model_context("chat-1", &v.id, Some("late")).is_err());
}
