//! port-of: renderer/shared/chat-metadata-update.test.ts

use aiden_chats::{apply_chat_meta_list_update, apply_chat_metadata_update};
use aiden_json::{Object, Value, json};

fn chat() -> Value {
    json!({ "id": "c1", "title": "Draft", "workspaceId": "w1", "updatedAt": 10, "thinkingLevel": "high" })
}

fn update(value: Value) -> Object {
    value.as_object().unwrap().clone()
}

fn pairs(rows: &[Value]) -> Vec<(String, Option<String>)> {
    rows.iter()
        .map(|row| {
            (
                row.get("id").and_then(Value::as_str).unwrap_or_default().to_owned(),
                row.get("thinkingLevel").and_then(Value::as_str).map(str::to_owned),
            )
        })
        .collect()
}

fn keys(row: &Value) -> Vec<&str> {
    row.as_object().map(|o| o.keys().map(String::as_str).collect()).unwrap_or_default()
}

/// ts: a reconciled level sets, clears or leaves the open chat's level
#[test]
fn a_reconciled_level_sets_clears_or_leaves_the_open_chats_level() {
    let base = json!({ "chatId": "c1", "title": "Draft", "workspaceId": "w1", "updatedAt": 20 });
    let mut set = base.clone();
    set.as_object_mut().unwrap().insert("thinkingLevel", "medium".into());
    assert_eq!(
        apply_chat_metadata_update(chat().as_object().unwrap(), &update(set))
            .get("thinkingLevel")
            .unwrap()
            .as_str()
            .unwrap(),
        "medium"
    );
    let mut cleared = base.clone();
    cleared.as_object_mut().unwrap().insert("thinkingLevel", Value::Null);
    let cleared_chat = apply_chat_metadata_update(chat().as_object().unwrap(), &update(cleared));
    assert!(!cleared_chat.contains_key("thinkingLevel"));
    let untouched = apply_chat_metadata_update(chat().as_object().unwrap(), &update(base));
    assert_eq!(untouched.get("thinkingLevel").unwrap().as_str().unwrap(), "high");
    assert_eq!(chat().get("thinkingLevel").unwrap().as_str().unwrap(), "high", "the cached chat is not mutated");
}

/// ts: the chat list applies the update to its row only and stays newest first
#[test]
fn the_chat_list_applies_the_update_to_its_row_only_and_stays_newest_first() {
    let other = json!({ "id": "c2", "title": "Other", "workspaceId": "w1", "updatedAt": 15, "thinkingLevel": "low" });
    let rows = vec![other.clone(), chat()];

    let lowered = apply_chat_meta_list_update(
        &rows,
        &update(json!({
            "chatId": "c1", "title": "Renamed", "workspaceId": "w1", "updatedAt": 30, "thinkingLevel": "medium",
        })),
    );
    let mut renamed = chat().as_object().unwrap().clone();
    renamed.insert("title", "Renamed".into());
    renamed.insert("updatedAt", Value::from(30.0));
    renamed.insert("thinkingLevel", "medium".into());
    assert_eq!(lowered, vec![Value::Object(renamed), other.clone()]);
    assert_eq!(lowered[1], other, "an unrelated row is the same object");

    let cleared = apply_chat_meta_list_update(
        &rows,
        &update(json!({
            "chatId": "c1", "title": "Draft", "workspaceId": "w1", "updatedAt": 30, "thinkingLevel": null,
        })),
    );
    assert!(!keys(&cleared[0]).contains(&"thinkingLevel"));

    let title_only = apply_chat_meta_list_update(
        &rows,
        &update(json!({ "chatId": "c1", "title": "Draft", "workspaceId": "w1", "updatedAt": 12 })),
    );
    assert_eq!(
        pairs(&title_only),
        vec![("c2".to_owned(), Some("low".to_owned())), ("c1".to_owned(), Some("high".to_owned()))]
    );
}
