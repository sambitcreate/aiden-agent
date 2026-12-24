//! rust-only: `appProposals` on stored messages (main #1129; `stored-message-fields.ts`, `chat-store-core.ts`
//! and `chat-export.ts` carry it without tests of their own).

use aiden_chats::export::project_aiden_chat_export;
use aiden_chats::{AppendMeta, CopyVisibleHistory, NewChat};
use aiden_json::{Object, Value, json};

use crate::support::{Scratch, id, messages, store};

fn card(id: &str) -> Value {
    json!({
        "version": 1,
        "id": id,
        "kind": "mcp.save",
        "title": "Add Docs",
        "summary": "A server for this chat",
        "fallback": "Add Docs — A server for this chat",
    })
}

fn field<'a>(message: &'a Value, name: &str) -> Option<&'a Value> {
    message.get(name)
}

#[test]
fn a_saved_reply_keeps_well_formed_cards_and_shows_their_words_where_cards_cannot_go() {
    let dir = Scratch::new("aiden-chat-proposals-");
    let store = store(dir.path());
    let chat = store.create(NewChat { workspace_id: Some("w".into()), ..Default::default() }).unwrap();
    let chat_id = id(&chat);
    let append = |message: Value| store.append_message(&chat_id, &message, AppendMeta::default()).unwrap();
    append(json!({ "role": "user", "content": "Add my docs server", "appProposals": [card("forged")] }));
    append(json!({ "role": "assistant", "content": "", "appProposals": [card("one")] }));
    append(json!({ "role": "assistant", "content": "Twice", "appProposals": [card("two"), card("two")] }));

    let stored = store.get(&chat_id).unwrap().unwrap();
    let shown = messages(&stored);
    assert_eq!(field(&shown[0], "appProposals"), None, "only a reply shows cards");
    assert_eq!(field(&shown[1], "appProposals"), Some(&json!([card("one")])));
    assert_eq!(field(&shown[2], "appProposals"), None, "a malformed list is dropped whole");

    // Another chat or a file cannot answer the card, so both get its words instead.
    let words = Some("Add Docs — A server for this chat");
    let copy =
        store.copy_visible_history_with(CopyVisibleHistory { source_chat_id: &chat_id, ..Default::default() }).unwrap();
    let exported = project_aiden_chat_export(&stored, "2026-12-23T00:00:00.000Z").unwrap();
    let exported: Object = exported.get("chat").and_then(Value::as_object).cloned().unwrap();
    for other in [messages(&copy), messages(&exported)] {
        let reply = other.iter().find(|message| field(message, "content").and_then(Value::as_str) == words);
        assert_eq!(field(reply.expect("the card's words"), "appProposals"), None);
    }
}

#[test]
fn a_reply_that_is_only_a_card_counts_as_the_last_reply() {
    let dir = Scratch::new("aiden-chat-proposals-");
    let store = store(dir.path());
    let chat = store.create(NewChat { workspace_id: Some("w".into()), ..Default::default() }).unwrap();
    let reply = json!({ "role": "assistant", "content": "", "createdAt": 7, "appProposals": [card("one")] });
    let saved = store.append_message(&id(&chat), &reply, AppendMeta::default()).unwrap();
    let meta = aiden_chats::meta_of(&saved);
    let last = messages(&saved).last().and_then(|message| message.get("id").cloned());
    assert_eq!(meta.get("lastAssistantMessageId").cloned(), last);
}
