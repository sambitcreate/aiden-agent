//! The phone turn's head system message is the TS workspace prompt
//! (`assembleWorkspacePromptWithMemory`): it names the chat's workspace folder and the ask
//! approval mode, and never the fixed placeholder sentence.

use aiden_json::{Value, json};

use crate::revocation::pair_device;
use crate::support::{Served, WORKSPACE_ID, text};

const API: &str = "/api/aiden/v1";

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_phone_turn_sends_the_assembled_workspace_prompt() {
    let mut served = Served::start().await;
    let (_device, credential) = pair_device(&served, "Prompt iPhone").await;
    let created = served
        .client
        .post(&format!("{API}/chats"), &credential, "prompt-chat-create-0001", &json!({"workspaceId": WORKSPACE_ID}))
        .await;
    assert_eq!(created.status, 201);
    let chat_id = text(&created.json(), "id");

    let reply = served.provider.enqueue_streamed_reply("Which folder?").unwrap();
    reply.push("This one.");
    reply.finish(false);
    let turn = served
        .client
        .post(
            &format!("{API}/chats/{chat_id}/turns"),
            &credential,
            "prompt-turn-start-00001",
            &json!({"text": "Which folder?"}),
        )
        .await;
    assert_eq!(turn.status, 202, "{}", String::from_utf8_lossy(&turn.decoded()));
    let stream_id = text(&turn.json(), "streamId");
    let (status, body) = served
        .client
        .sse_until(&format!("{API}/streams/{stream_id}/events"), &credential, |t| {
            t.contains("\"type\":\"done\"") || t.contains("\"type\":\"error\"")
        })
        .await;
    assert_eq!(status, 200);
    assert!(body.contains("\"type\":\"done\""), "{body}");

    let completion = served
        .provider
        .requests()
        .into_iter()
        .rev()
        .find(|r| r.method == "POST" && r.url.contains("chat/completions"))
        .expect("a completion request");
    let messages = completion.body.get("messages").and_then(Value::as_array).expect("messages");
    let system = messages.first().expect("head message");
    assert_eq!(system.get("role").and_then(Value::as_str), Some("system"));
    let content = system.get("content").and_then(Value::as_str).expect("system text");
    let folder = served.profile.workspace.to_string_lossy().into_owned();
    assert!(content.contains(&folder), "the prompt names the workspace folder: {content}");
    assert!(
        !content.contains("You are Aiden, a helpful assistant on the person's computer."),
        "the fixed v0.1 sentence is gone"
    );
    served.stop().await;
}
