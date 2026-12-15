//! port-of: main/services/bot-chat-store.test.ts

use aiden_bots::bot_chat_store::list_chats_by_bot;
use aiden_chats::store::{AppendMeta, ChatStore, ChatStoreOptions, CopyVisibleHistory, NewChat};
use aiden_json::{Object, Value};
use tempfile::tempdir;

fn id(obj: &Object) -> String {
    obj.get("id").and_then(Value::as_str).unwrap().to_owned()
}

/// ts: bot chats are durable chats excluded only from regular lists
#[test]
fn bot_chats_are_durable_chats_excluded_only_from_regular_lists() {
    let dir = tempdir().unwrap();
    let store = ChatStore::new(dir.path(), ChatStoreOptions::default());
    let regular = store.create(NewChat { workspace_id: Some("workspace-1".into()), ..Default::default() }).unwrap();
    let bot = store
        .create(NewChat {
            workspace_id: Some("workspace-1".into()),
            bot_id: Some("bot-1".into()),
            ..Default::default()
        })
        .unwrap();

    let mut all_ids: Vec<String> = store.list(None).unwrap().iter().map(id).collect();
    all_ids.sort();
    let mut expected = vec![id(&bot), id(&regular)];
    expected.sort();
    assert_eq!(all_ids, expected);

    let regular_ids: Vec<String> = store.list_regular(Some("workspace-1")).unwrap().iter().map(id).collect();
    assert_eq!(regular_ids, vec![id(&regular)]);

    let bot_ids: Vec<String> = list_chats_by_bot(&store, "bot-1").unwrap().iter().map(id).collect();
    assert_eq!(bot_ids, vec![id(&bot)]);
    assert_eq!(store.get(&id(&bot)).unwrap().unwrap().get("botId").and_then(Value::as_str), Some("bot-1"));

    let bot_id_str = id(&bot);
    let copied = store
        .copy_visible_history_with(CopyVisibleHistory {
            source_chat_id: &bot_id_str,
            target_chat_id: Some("bot-chat-copy-1"),
            expected_workspace_id: Some("workspace-1"),
            target_workspace_id: Some("managed-home-1"),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(copied.get("id").and_then(Value::as_str), Some("bot-chat-copy-1"));
    assert_eq!(copied.get("botId").and_then(Value::as_str), Some("bot-1"));
    assert_eq!(copied.get("workspaceId").and_then(Value::as_str), Some("managed-home-1"));
}

/// ts: Bot list metadata maintains only one bounded visible-message preview
#[test]
fn bot_list_metadata_maintains_only_one_bounded_visible_message_preview() {
    let dir = tempdir().unwrap();
    let store = ChatStore::new(dir.path(), ChatStoreOptions::default());
    let chat = store
        .create(NewChat {
            workspace_id: Some("managed-home-1".into()),
            bot_id: Some("bot-1".into()),
            ..Default::default()
        })
        .unwrap();
    let chat_id = id(&chat);

    let mut msg1 = Object::new();
    msg1.insert("role", Value::String("assistant".into()));
    msg1.insert("content", Value::String("How can I help?".into()));
    store.append_message(&chat_id, &Value::Object(msg1), AppendMeta::default()).unwrap();
    let first_meta = list_chats_by_bot(&store, "bot-1").unwrap();
    assert_eq!(first_meta[0].get("preview").and_then(Value::as_str), Some("How can I help?"));

    let mut msg2 = Object::new();
    msg2.insert("role", Value::String("user".into()));
    msg2.insert("content", Value::String(format!("latest {}", "x".repeat(3_000)).into()));
    store.append_message(&chat_id, &Value::Object(msg2), AppendMeta::default()).unwrap();

    let second_meta = list_chats_by_bot(&store, "bot-1").unwrap();
    let preview = second_meta[0].get("preview").and_then(Value::as_str).unwrap();
    assert!(preview.starts_with("latest "));
    assert_eq!(preview.chars().count(), 500);
    assert!(!second_meta[0].contains_key("messages"));
}
