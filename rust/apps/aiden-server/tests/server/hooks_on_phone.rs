//! rust-only (S-final2): the person's hooks on `aiden serve` phone turns — a PreToolUse hook's
//! Allow runs a write without its approval card (the gate's step 7), and deleting the chat from
//! the phone runs its SessionEnd hooks (`forgetDeletedChat` → `endChatWorkspaceSession`).

use std::path::Path;
use std::time::Duration;

use aiden_fake_provider::{ScriptedCall, ToolScenario};
use aiden_json::{Object, Value, json};

use crate::client::{Client, Response};
use crate::support::{Served, WORKSPACE_ID, text};

const API: &str = "/api/aiden/v1";

fn ok(response: &Response, status: u16, label: &str) -> Value {
    assert_eq!(response.status, status, "{label}: {}", String::from_utf8_lossy(&response.decoded()));
    response.json()
}

/// The SSE events of a stream until its terminal event.
async fn events_until_end(client: &Client, credential: &str, stream: &str) -> Vec<Value> {
    let terminal = |text: &str| {
        ["\"type\":\"done\"", "\"type\":\"error\"", "\"type\":\"cancelled\""].iter().any(|t| text.contains(t))
    };
    let (status, body) = client.sse_until(&format!("{API}/streams/{stream}/events"), credential, terminal).await;
    assert_eq!(status, 200);
    body.split("\n\n")
        .filter(|chunk| chunk.starts_with("id: "))
        .filter_map(|chunk| chunk.lines().find_map(|l| l.strip_prefix("data: ")))
        .map(|data| aiden_json::parse(data).unwrap())
        .collect()
}

async fn save_hook(served: &Served, event: &str, matcher: Option<&str>, command: String) {
    let saved = served
        .host
        .hooks
        .save_hook(aiden_hooks::HookProposalInput {
            scope: aiden_hooks::HookScope::Global,
            event: event.to_owned(),
            matcher: matcher.map(str::to_owned),
            handler: Some(serde_json::json!({ "type": "command", "command": command })),
            name: Some(format!("{event} hook")),
            existing_id: None,
            delete: false,
            origin: aiden_hooks::HookOrigin::Owner,
        })
        .await;
    assert!(matches!(saved, aiden_hooks::HookResult::Ok(_)), "the owner's {event} hook saves");
}

async fn wait_for_file(path: &Path) -> String {
    for _ in 0..200 {
        if let Ok(text) = std::fs::read_to_string(path)
            && !text.is_empty()
        {
            return text;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{} was never written", path.display());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_hooks_allow_skips_the_phones_card_and_a_phone_delete_runs_session_end() {
    let mut served = Served::start().await;
    let marker = served.profile.root.path().join("session-end.json");
    let allow = r#"echo '{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"allow"}}'"#;
    save_hook(&served, "PreToolUse", Some("Write"), allow.to_owned()).await;
    save_hook(&served, "SessionEnd", None, format!("cat > '{}'", marker.display())).await;
    let (_device, credential) = crate::revocation::pair_device(&served, "Hook phone").await;
    let client = &served.client;

    let created = ok(
        &client
            .post(
                &format!("{API}/chats"),
                &credential,
                "chat-create-key-hooks01",
                &json!({"workspaceId": WORKSPACE_ID}),
            )
            .await,
        201,
        "create chat",
    );
    let chat_id = text(&created, "id");

    // An Ask workspace would card this write; the hook's Allow runs it.
    let mut arguments = Object::new();
    arguments.insert("path", "hooked.txt".into());
    arguments.insert("content", "Allowed by a hook.".into());
    served
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "Write the hooked note".to_owned(),
            calls: vec![ScriptedCall { name: "write_file".to_owned(), arguments }],
            final_text: "The hooked note is written.".to_owned(),
        })
        .unwrap();
    let turn = ok(
        &client
            .post(
                &format!("{API}/chats/{chat_id}/turns"),
                &credential,
                "turn-start-key-hooks001",
                &json!({"text": "Write the hooked note"}),
            )
            .await,
        202,
        "turn",
    );
    let stream = text(&turn, "streamId");
    let events = events_until_end(client, &credential, &stream).await;
    assert_eq!(text(events.last().unwrap(), "type"), "done", "{events:?}");
    assert!(
        !aiden_json::to_string(&Value::Array(events.clone())).contains("waiting_for_approval"),
        "no approval card: {events:?}"
    );
    assert_eq!(std::fs::read_to_string(served.profile.workspace.join("hooked.txt")).unwrap(), "Allowed by a hook.");

    // The phone deletes the chat: its SessionEnd hooks run.
    let chat = ok(&client.get(&format!("{API}/chats/{chat_id}"), &credential, &[]).await, 200, "chat");
    let revision = match chat.get("revision") {
        Some(Value::String(s)) => s.to_string(),
        Some(other) => aiden_json::to_string(other),
        None => panic!("the chat has a revision: {}", aiden_json::to_string(&chat)),
    };
    let auth = format!("Bearer {credential}");
    let deleted = client
        .send(
            "DELETE",
            &format!("{API}/chats/{chat_id}"),
            &[("authorization", auth.as_str()), ("aiden-protocol-version", "1"), ("if-match", revision.as_str())],
            None,
        )
        .await;
    assert_eq!(deleted.status, 204, "{}", String::from_utf8_lossy(&deleted.decoded()));
    let payload: serde_json::Value = serde_json::from_str(&wait_for_file(&marker).await).expect("hook payload JSON");
    assert_eq!(payload["hook_event_name"], "SessionEnd");
    assert_eq!(payload["session_id"], chat_id.as_str());
    assert_eq!(payload["aiden_reason"], "chat_deleted");
    served.stop().await;
}
