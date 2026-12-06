//! port-of: main/services/generation-messages.test.ts
//!
//! The stored Pi provenance half. The parser is `aiden-chats::message_fields`
//! (`parseStoredPiAssistantMessage`); the privacy migration runs on every chat load.

use std::fs;

use aiden_chats::message_fields::parse_stored_pi_assistant_message;
use aiden_chats::{AppendMeta, ChatStore, ChatStoreOptions, NewChat};
use aiden_json::{Value, json};

fn valid() -> Value {
    json!({
        "role": "assistant",
        "content": [{ "type": "text", "text": "answer" }],
        "api": "anthropic-messages",
        "provider": "anthropic",
        "model": "claude",
        "usage": {
            "input": 1, "output": 1, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 2,
            "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0 }
        },
        "stopReason": "stop",
        "timestamp": 10
    })
}

fn with(mut value: Value, key: &str, replace: Value) -> Value {
    value.as_object_mut().unwrap().insert(key, replace);
    value
}

fn with_usage(mut value: Value, key: &str, replace: Value) -> Value {
    value.as_object_mut().unwrap().get_mut("usage").unwrap().as_object_mut().unwrap().insert(key, replace);
    value
}

fn with_cost(mut value: Value, key: &str, replace: Value) -> Value {
    value
        .as_object_mut()
        .unwrap()
        .get_mut("usage")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .get_mut("cost")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .insert(key, replace);
    value
}

/// ts: stored Pi provenance rejects malformed nested provider protocol
#[test]
fn stored_pi_provenance_rejects_malformed_nested_provider_protocol() {
    assert_eq!(parse_stored_pi_assistant_message(Some(&valid())), Some(valid()));
    for malformed in [
        with(valid(), "provider", Value::from("")),
        with(valid(), "content", json!([{ "type": "image", "data": "private" }])),
        with(valid(), "content", json!([{ "type": "toolCall", "id": "", "name": "read", "arguments": {} }])),
        with(valid(), "usage", json!({})),
        with_usage(valid(), "input", Value::Number(f64::NAN)),
        with_cost(valid(), "total", json!(-1)),
    ] {
        assert_eq!(parse_stored_pi_assistant_message(Some(&malformed)), None, "{malformed:?}");
    }
}

/// ts: stored Pi provenance strips raw provider errors and diagnostics
#[test]
fn stored_pi_provenance_strips_raw_provider_errors_and_diagnostics() {
    const PRIVATE_CANARY: &str = "PRIVATE_PROVIDER_ERROR_91fc";
    let failed = with(with(valid(), "stopReason", Value::from("error")), "errorMessage", Value::from(PRIVATE_CANARY));
    let mut failed = failed;
    failed.as_object_mut().unwrap().insert("diagnostics", json!({ "privateCanary": PRIVATE_CANARY }));

    let parsed = parse_stored_pi_assistant_message(Some(&failed)).unwrap();
    assert!(!aiden_json::to_string(&parsed).contains(PRIVATE_CANARY));

    // The write path: a stored assistant message loses both fields when the chat is read
    // back, and the repaired payload is written without them.
    let root = tempfile::tempdir().unwrap();
    let store = ChatStore::new(root.path(), ChatStoreOptions::default());
    let chat = store.create(NewChat { id: Some("provenance-chat".into()), ..NewChat::default() }).unwrap();
    let chat_id = chat.get("id").and_then(Value::as_str).unwrap().to_owned();
    store
        .append_message(
            &chat_id,
            &json!({
                "id": "assistant-1",
                "role": "assistant",
                "content": "partial",
                "createdAt": 10,
                "pi": failed,
            }),
            AppendMeta::default(),
        )
        .unwrap();
    // A fresh store reads the payload back through the owner policy, which strips the fields
    // and rewrites the chat.
    let reopened = ChatStore::new(root.path(), ChatStoreOptions::default());
    let loaded = reopened.get(&chat_id).unwrap().unwrap();
    let serialized = aiden_json::to_string(&Value::Object(loaded));
    assert!(!serialized.contains(PRIVATE_CANARY));
    let raw = fs::read_to_string(root.path().join(format!("{chat_id}.json"))).unwrap();
    assert!(!raw.contains(PRIVATE_CANARY));
}
