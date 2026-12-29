//! The host's chat-turn admission (TS `chatTurnAdmission`): a chat whose first message commit
//! holds the append lease refuses a phone turn with 409 `turn_already_active` and saves no user
//! message, and the same request is admitted once the lease releases.
//!
//! rust-only: the TS suite covers the 409 through `beginChatTurn` returning null
//! (`aiden-remote-chats.test.ts`); this drives a held lease through the real `aiden-server` host
//! so the phone turn path provably reaches `Turns`' `ChatTurnAdmission`.

use aiden_core::Clock as _;
use aiden_json::Value;
use aiden_json::json;

use crate::revocation::pair_device;
use crate::support::{Served, WORKSPACE_ID, text};

const API: &str = "/api/aiden/v1";

/// rust-only (`onPersonWrote: (chatId) => chatTriage.wake(chatId)`): a message a phone sends in a
/// running reply is the person writing in the chat, so it ends the chat's snooze.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_steer_from_a_phone_ends_the_chats_snooze() {
    let mut served = Served::start().await;
    let (_device, credential) = pair_device(&served, "Steering iPhone").await;
    let post = async |path: String, key: &str, body: Value| {
        let answer = served.client.post(&format!("{API}{path}"), &credential, key, &body).await;
        assert!(matches!(answer.status, 200..300), "{path}: {}", String::from_utf8_lossy(&answer.decoded()));
        answer.json()
    };
    let snoozed = async |chat_id: &str| {
        let listed = served.client.get(&format!("{API}/chat-summaries"), &credential, &[]).await.json();
        let rows = listed.get("summaries").and_then(Value::as_array).expect("rows");
        let row = rows.iter().find(|row| text(row, "id") == chat_id).expect("the chat's row");
        row.get("snoozedUntil").is_some()
    };
    let chat_id = text(&post("/chats".into(), "steer-chat-key-0001", json!({"workspaceId": WORKSPACE_ID})).await, "id");
    let reply = served.provider.enqueue_streamed_reply("Write the report").unwrap();
    let asked = json!({"text": "Write the report"});
    let stream = text(&post(format!("/chats/{chat_id}/turns"), "steer-turn-key-0001", asked).await, "streamId");
    let in_an_hour = aiden_core::SystemClock::new().now_ms() + 3_600_000;
    let later = json!({"snoozeUntil": aiden_remote_proto::time::iso_millis(in_an_hour).expect("a time")});
    post(format!("/chats/{chat_id}/triage"), "steer-snooze-key-001", later).await;
    assert!(snoozed(&chat_id).await);

    let steer = json!({"mode": "steer", "text": "Keep it short."});
    post(format!("/streams/{stream}/inputs"), "steer-input-key-0001", steer).await;
    assert!(!snoozed(&chat_id).await, "the person wrote in it");
    reply.finish(false);
    served.stop().await;
}

fn message_count(chat: &Value) -> usize {
    chat.get("messages").and_then(Value::as_array).map_or(0, Vec::len)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_held_turn_lease_refuses_a_phone_turn_and_releases_it_to_the_next_send() {
    let mut served = Served::start().await;
    let (_device, credential) = pair_device(&served, "Admission iPhone").await;
    let created = served
        .client
        .post(&format!("{API}/chats"), &credential, "admission-chat-0001", &json!({"workspaceId": WORKSPACE_ID}))
        .await;
    assert_eq!(created.status, 201, "{}", String::from_utf8_lossy(&created.decoded()));
    let chat_id = text(&created.json(), "id");

    // A first message commit holds the chat's lease, as TS `beginChatTurn` does between its
    // append and its handoff to generation.
    let lease = served
        .host
        .turns
        .admission()
        .try_begin(&chat_id, "turn-held", "remote:held-document", false)
        .expect("the chat is idle, so its lease is admitted");
    assert!(served.host.turns.admission().is_admitted(&chat_id));

    let refused = served
        .client
        .post(&format!("{API}/chats/{chat_id}/turns"), &credential, "admission-turn-0001", &json!({"text": "Hello"}))
        .await;
    assert_eq!(refused.status, 409, "{}", String::from_utf8_lossy(&refused.decoded()));
    let error = refused.json();
    let error = error.get("error").expect("an error object");
    assert_eq!(text(error, "code"), "turn_already_active");
    assert_eq!(text(error, "message"), "This chat already has a response in progress.");

    // The refused turn saved no user message.
    let read = served.client.get(&format!("{API}/chats/{chat_id}"), &credential, &[]).await;
    assert_eq!(read.status, 200);
    assert_eq!(message_count(&read.json()), 0, "the refused turn appended nothing");

    // Releasing the lease (handoff/abort) admits the next send. Hold the streamed reply open so
    // we deterministically observe the saved user message and active-generation busy gate before
    // the assistant reply lands.
    lease.release().expect("the lease releases");
    lease.settle_async_work(false).expect("the lease settles");
    assert!(!served.host.turns.admission().is_admitted(&chat_id));
    let reply = served.provider.enqueue_streamed_reply("Hello").unwrap();
    let admitted = served
        .client
        .post(&format!("{API}/chats/{chat_id}/turns"), &credential, "admission-turn-0002", &json!({"text": "Hello"}))
        .await;
    assert_eq!(admitted.status, 202, "{}", String::from_utf8_lossy(&admitted.decoded()));
    let read = served.client.get(&format!("{API}/chats/{chat_id}"), &credential, &[]).await;
    assert_eq!(message_count(&read.json()), 1, "the admitted turn saved its user message");

    // While the handed-off generation runs, a concurrent send is also refused with 409 and saves nothing.
    let busy = served
        .client
        .post(&format!("{API}/chats/{chat_id}/turns"), &credential, "admission-turn-0003", &json!({"text": "Again"}))
        .await;
    assert_eq!(busy.status, 409, "{}", String::from_utf8_lossy(&busy.decoded()));
    assert_eq!(text(busy.json().get("error").expect("error object"), "code"), "turn_already_active");
    let read = served.client.get(&format!("{API}/chats/{chat_id}"), &credential, &[]).await;
    assert_eq!(message_count(&read.json()), 1, "the busy refusal saved nothing");

    // Complete the streamed reply and wait for the assistant message to persist.
    reply.push("Hi there");
    reply.finish(false);
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let chat = served.client.get(&format!("{API}/chats/{chat_id}"), &credential, &[]).await.json();
        if message_count(&chat) == 2 {
            let messages = chat.get("messages").and_then(Value::as_array).unwrap();
            assert_eq!(text(&messages[0], "role"), "user");
            assert_eq!(text(&messages[1], "role"), "assistant");
            assert_eq!(text(&messages[1], "text"), "Hi there");
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "assistant reply did not persist in time: {chat:?}");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    served.stop().await;
}
