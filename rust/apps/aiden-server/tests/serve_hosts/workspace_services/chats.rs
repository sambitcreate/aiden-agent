//! The workspace a phone's chat is made in and moved to (`packages/cli/src/remote-chats.ts`,
//! `create` and `moveEmptyToWorkspace` in `main/services/chat-application-service.ts`).

use aiden_json::json;

use super::{Project, confirmed, refused, text};
use crate::support::{HOST_ANALYTICS_LOCK, WORKSPACE_ID};

#[tokio::test(flavor = "multi_thread")]
async fn a_phone_makes_and_moves_a_chat_only_in_workspaces_that_are_there() {
    let _analytics_guard = HOST_ANALYTICS_LOCK.lock().await;
    let project = Project::new();
    let serving = project.start().await;
    let phone = serving.pair("Phone", None).await;
    let gone = json!({ "workspaceId": "cli-gone" });
    refused(serving.change(&phone, "/chats", "chat-gone-0000000001", &gone).await, 409, "workspace_unavailable");

    let body = json!({ "workspaceId": WORKSPACE_ID });
    let (status, chat) = serving.change(&phone, "/chats", "chat-made-0000000001", &body).await;
    assert_eq!(status, 201, "{}", aiden_json::to_string(&chat));
    let path = format!("/chats/{}/move", text(&chat, &["id"]));
    let other = serving.workspace(&project, &["scratch"]).await.unwrap();
    let other = other["id"].as_str().unwrap();

    let go = async |to: &str, key: &str, revision: &str| {
        let headers = [("idempotency-key", key), ("if-match", revision)];
        serving.send(&phone, "POST", &path, &headers, Some(&confirmed(&[("workspaceId", to)]))).await
    };
    let revision = text(&chat, &["revision"]).to_owned();
    refused(go("cli-gone", "move-gone-0000000001", &revision).await, 409, "workspace_unavailable");
    let (status, moved) = go(other, "move-made-0000000001", &revision).await;
    assert_eq!((status, text(&moved, &["workspaceId"])), (200, other), "{}", aiden_json::to_string(&moved));
    refused(go(WORKSPACE_ID, "move-late-0000000001", &revision).await, 409, "revision_conflict");
    let read = serving.get(&phone, &format!("/chats/{}", text(&chat, &["id"]))).await;
    assert_eq!(text(&read, &["workspaceId"]), other);
    serving.host.stop().await;
}
