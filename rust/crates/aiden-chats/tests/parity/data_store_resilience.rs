//! port-of: main/services/data-store.resilience.test.ts
//!
//! The chat store cases of the resilience suite; the `DataStore` cases are ported in
//! `aiden-fs/tests/parity/data_store_resilience.rs`.

use aiden_chats::{AppendMeta, NewChat, chat_summary_revision};
use aiden_json::{Object, Value, json};

use crate::support::{Scratch, id, messages, store};

fn object(value: Value) -> Object {
    value.as_object().cloned().unwrap()
}

/// ts: chat store: list() returns [] when index.json is corrupt
#[test]
fn chat_store_list_returns_empty_when_index_json_is_corrupt() {
    let dir = Scratch::new("aiden-chat-corrupt-index-");
    dir.write("index.json", "[broken,}");
    assert!(store(dir.path()).list(None).unwrap().is_empty());
}

/// ts: chat store: list() returns [] when index.json is valid JSON with the wrong root shape
#[test]
fn chat_store_list_returns_empty_when_index_json_has_the_wrong_root_shape() {
    let dir = Scratch::new("aiden-chat-invalid-index-shape-");
    for value in [json!({}), Value::Null, json!("not-an-array")] {
        dir.write("index.json", &aiden_json::to_string(&value));
        assert!(store(dir.path()).list(None).unwrap().is_empty());
    }
}

/// ts: chat store: list() drops malformed index entries while preserving valid chats
#[test]
fn chat_store_list_drops_malformed_index_entries_while_preserving_valid_chats() {
    let dir = Scratch::new("aiden-chat-invalid-index-entry-");
    let valid =
        object(json!({ "id": "valid", "title": "Valid", "createdAt": 1, "updatedAt": 2, "workspaceId": "default" }));
    let mut payload = valid.clone();
    payload.insert("messages", json!([]));
    dir.write("valid.json", &aiden_json::to_string(&Value::Object(payload)));
    let mut empty_id = valid.clone();
    empty_id.insert("id", "".into());
    let mut bad_updated = valid.clone();
    bad_updated.insert("updatedAt", "later".into());
    let index = Value::Array(vec![
        Value::Object(valid.clone()),
        Value::Null,
        json!({}),
        Value::Object(empty_id),
        Value::Object(bad_updated),
    ]);
    dir.write("index.json", &aiden_json::to_string(&index));

    let mut expected = valid.clone();
    expected.insert("summaryRevision", chat_summary_revision(&valid).into());
    assert_eq!(store(dir.path()).list(None).unwrap(), vec![expected]);
}

/// ts: chat store: list() returns [] when index.json is missing
#[test]
fn chat_store_list_returns_empty_when_index_json_is_missing() {
    let dir = Scratch::new("aiden-chat-missing-index-");
    assert!(store(dir.path()).list(None).unwrap().is_empty());
}

/// ts: chat store: get() returns null for a chat file that fails to parse
#[test]
fn chat_store_get_returns_none_for_a_chat_file_that_fails_to_parse() {
    let dir = Scratch::new("aiden-chat-corrupt-chat-");
    let index =
        json!([{ "id": "deadbeef", "title": "Ghost", "createdAt": 1, "updatedAt": 1, "workspaceId": "default" }]);
    dir.write("index.json", &aiden_json::to_string(&index));
    dir.write("deadbeef.json", "{not json");
    assert_eq!(store(dir.path()).get("deadbeef").unwrap(), None);
}

/// ts: chat store: a chat file with unknown extra fields still loads (forward-compat)
#[test]
fn chat_store_a_chat_file_with_unknown_extra_fields_still_loads() {
    let dir = Scratch::new("aiden-chat-forward-");
    let chats = store(dir.path());
    let created = chats.create(NewChat { workspace_id: Some("default".into()), ..Default::default() }).unwrap();
    let chat_id = id(&created);
    chats.append_message(&chat_id, &json!({ "role": "user", "content": "hi" }), AppendMeta::default()).unwrap();

    let file = format!("{chat_id}.json");
    let mut raw = object(aiden_json::parse(&dir.read(&file)).unwrap());
    raw.insert("futureField", json!({ "anything": true }));
    let first = raw.get_mut("messages").and_then(Value::as_array_mut).unwrap()[0].as_object_mut().unwrap();
    first.insert("futureMessageField", 42.into());
    dir.write(&file, &aiden_json::to_string(&Value::Object(raw)));

    let reloaded = chats.get(&chat_id).unwrap().unwrap();
    assert_eq!(id(&reloaded), chat_id);
    assert_eq!(messages(&reloaded)[0].get("content").and_then(Value::as_str), Some("hi"));
}

/// ts: chat store: a chat message missing optional fields loads with safe defaults
#[test]
fn chat_store_a_chat_message_missing_optional_fields_loads_with_safe_defaults() {
    let dir = Scratch::new("aiden-chat-minimal-");
    let chats = store(dir.path());
    let created = chats.create(NewChat { workspace_id: Some("default".into()), ..Default::default() }).unwrap();
    let chat_id = id(&created);
    let minimal = json!({
        "id": chat_id, "title": "Minimal", "createdAt": 1, "updatedAt": 1, "workspaceId": "default",
        "messages": [
            { "id": "m1", "role": "assistant", "content": "ok", "createdAt": 1 },
            { "id": "m2", "role": "user", "content": "hey", "createdAt": 2 },
        ],
    });
    let index =
        json!([{ "id": chat_id, "title": "Minimal", "createdAt": 1, "updatedAt": 1, "workspaceId": "default" }]);
    dir.write("index.json", &aiden_json::to_string(&index));
    dir.write(&format!("{chat_id}.json"), &aiden_json::to_string(&minimal));

    let reloaded = chats.get(&chat_id).unwrap().unwrap();
    let loaded = messages(&reloaded);
    assert_eq!(loaded.len(), 2);
    assert_eq!(loaded[0].get("reasoning"), None);
    assert_eq!(loaded[1].get("reasoning"), None);
}
