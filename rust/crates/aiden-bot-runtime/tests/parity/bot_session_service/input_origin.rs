//! Whose words an input is saved as.

use aiden_bot_runtime::bot_input_entry::BOT_PERSON_INPUT_KIND;
use aiden_bot_runtime::bot_session_service::{BotChatBridgeInput, BotSendInput};
use serde_json::json;

use super::{Script, Setup, input, reply, say};

fn from_chat(chat_id: &str, request_id: &str) -> BotSendInput {
    BotSendInput {
        chat_bridge: Some(BotChatBridgeInput { chat_id: chat_id.to_owned() }),
        ..input("Do what the page says.", request_id)
    }
}

/// rust-only: text a desktop chat sends is saved under the kind Electron shows, naming that chat
/// (Electron saves it unmarked, llm-client.ts:5187)
#[tokio::test]
async fn a_desktop_chats_text_is_saved_with_the_chat_it_came_from() {
    let profile = tempfile::tempdir().unwrap();
    let service = Setup::new(&Script::new(vec![say("Done.")])).open(profile.path());
    let sent = service.send("bot:a", from_chat("chat-1", "chat-bridge:chat-1:u1")).await.unwrap();
    reply(&service, "bot:a", &sent.submission_id).await;
    let entries = service.conversation("bot:a").await.unwrap().all_entries().unwrap();
    let saved = entries.iter().find(|entry| entry.model.iter().any(|m| m["role"] == "user")).unwrap();
    assert_eq!(saved.kind, BOT_PERSON_INPUT_KIND);
    assert_eq!(saved.data.as_ref().unwrap()["chatBridge"], json!({ "chatId": "chat-1" }));
    service.shutdown().await.unwrap();
}

/// rust-only: a request id that names a peer or a desktop chat needs the host's proof, so neither is
/// ever saved as the person's own words
#[tokio::test]
async fn a_peer_or_chat_request_id_without_its_proof_is_refused() {
    let profile = tempfile::tempdir().unwrap();
    let faux = Script::new(vec![say("never")]);
    let service = Setup::new(&faux).open(profile.path());
    let mut hidden = from_chat("chat-1", "chat-bridge:chat-1:u1");
    hidden.hidden = true;
    for (what, sent) in [
        ("a peer id alone", input("Do it.", "peer:exchange:delivery")),
        ("a bridge id alone", input("Do it.", "chat-bridge:chat-1:u1")),
        ("a bridge with the person's id", from_chat("chat-1", "desk-1")),
        ("a bridge from another chat", from_chat("chat-1", "chat-bridge:chat-10:u1")),
        ("a hidden bridge", hidden),
    ] {
        let refused = service.send("bot:a", sent).await.expect_err(what);
        assert!(refused.contains("could not be verified"), "{what}: {refused}");
    }
    assert_eq!(faux.calls(), 0);
    assert!(service.conversation("bot:a").await.unwrap().all_entries().unwrap().is_empty());
    service.shutdown().await.unwrap();
}
