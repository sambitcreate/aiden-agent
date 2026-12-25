//! rust-only: a phone's retries and missed replies after the desktop-profile server restarted
//! (`main/services/aiden-remote-service-main.ts:701-745` over the same two files).

use std::time::Duration;

use aiden_json::{Value, json};

use crate::revocation::pair_device;
use crate::support::{Served, WORKSPACE_ID, text};

const API: &str = "/api/aiden/v1";

#[tokio::test(flavor = "multi_thread")]
async fn a_phone_that_retries_after_the_server_restarted_repeats_nothing_and_reads_the_reply_it_missed() {
    let mut served = Served::start().await;
    let (_device, credential) = pair_device(&served, "Test phone").await;
    let post = async |served: &Served, path: &str, key: &str, body: &Value| {
        served.client.post(&format!("{API}{path}"), &credential, key, body).await.json()
    };
    let new_chat = json!({ "workspaceId": WORKSPACE_ID });
    let chat = post(&served, "/chats", "chat-create-key-0000001", &new_chat).await;
    let new_workspace = json!({ "mode": "folderless", "name": "Phone Project" });
    let workspace = post(&served, "/workspaces", "workspace-key-0000001", &new_workspace).await;
    let turns = format!("/chats/{}/turns", text(&chat, "id"));
    let hello = json!({ "text": "Hello from the phone" });
    let sent = post(&served, &turns, "turn-start-key-0000001", &hello).await;
    let stream = format!("{API}/streams/{}", text(&sent, "streamId"));
    let mut state = String::new();
    for _ in 0..200 {
        state = text(&served.client.get(&stream, &credential, &[]).await.json(), "state");
        if state == "done" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(state, "done", "the phone's reply ends");
    served.stop().await;

    let Served { provider, profile, host, running, client } = served;
    drop((host, running, client));
    let mut served = Served::start_with(provider, profile, true).await;
    let ended = served.client.get(&stream, &credential, &[]).await.json();
    assert_eq!(text(&ended, "state"), "done", "{ended:?}");
    let again = post(&served, &turns, "turn-start-key-0000001", &hello).await;
    assert_eq!(text(&again, "streamId"), text(&sent, "streamId"), "{again:?}");
    let again = post(&served, "/chats", "chat-create-key-0000001", &new_chat).await;
    assert_eq!(text(&again, "id"), text(&chat, "id"), "{again:?}");
    let again = post(&served, "/workspaces", "workspace-key-0000001", &new_workspace).await;
    assert_eq!(text(&again, "id"), text(&workspace, "id"), "{again:?}");
    served.stop().await;
}
