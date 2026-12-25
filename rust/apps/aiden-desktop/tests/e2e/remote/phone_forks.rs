//! rust-only: a paired phone's fork goes through the window's own fork
//! (`createDesktopChatForkService`, `main/services/chat-fork-service-main.ts`, given to the phone in
//! `main/services/aiden-remote-service-main.ts`): the same folders, the same refusals.
//! The service's own cases are ported in `crates/aiden-chats` and `crates/aiden-remote-server`.
//!
//! Loopback only; never the real Keychain.

use aiden_chats::generative_ui_store::{ChatHtmlArtifact, StageHtmlInput};
use aiden_e2e::{AppHarness, read_json};
use aiden_json::{Value, json};

use crate::remote_restart_and_media::{Phone, launch_and_pair, text};

/// One message of the phone and its reply in `chat_id`.
fn first_turn(app: &mut AppHarness, phone: &Phone, chat_id: &str, key: &str) {
    let (status, sent) =
        phone.post(&format!("/chats/{chat_id}/turns"), key, &json!({ "text": "Hello from the phone" }));
    assert_eq!(status, 202, "{sent:?}");
    let stream = format!("/streams/{}", text(&sent, "streamId"));
    app.wait_until("the phone's reply ends", |_| text(&phone.get(&stream).1, "state") == "done");
    app.wait_until("the turn settles", |app| app.state().turns.live.is_empty());
}

/// Asks for a fork after the chat's last reply.
fn fork(phone: &Phone, chat_id: &str, key: &str) -> (u16, Value) {
    let (status, chat) = phone.get(&format!("/chats/{chat_id}"));
    assert_eq!(status, 200, "{chat:?}");
    let messages = chat.get("messages").and_then(Value::as_array).cloned().unwrap_or_default();
    let reply = messages.last().map(|message| text(message, "id").to_owned()).expect("a reply");
    let (status, body) = phone.send(
        "POST",
        &format!("/chats/{chat_id}/fork"),
        &[("idempotency-key", key), ("if-match", text(&chat, "revision"))],
        Some(&json!({ "messageId": reply, "position": "after" })),
    );
    (status, aiden_json::parse_bytes(&body).unwrap_or(Value::Null))
}

fn workspace_record(app: &AppHarness, id: &str) -> Value {
    let config = read_json(&app.paths().user_data.join("config.json"));
    let saved = config.get("workspaces").and_then(Value::as_array).cloned().unwrap_or_default();
    saved.into_iter().find(|workspace| text(workspace, "id") == id).expect("the saved workspace")
}

/// `prepareNoWorkspace`: a chat without a workspace keeps a private folder, so its fork gets a new,
/// empty one that asks before it changes anything, never the folder of its source.
#[test]
fn a_phones_fork_of_a_chat_without_a_workspace_gets_a_folder_of_its_own() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, phone) = launch_and_pair();
    // The folder the phone names is gone, so its chat starts in one of its own.
    let new_chat = json!({ "workspaceId": "workspace-gone-0001", "noWorkspace": true });
    let (status, chat) = phone.post("/chats", "fork-folder-key-0001", &new_chat);
    assert_eq!(status, 201, "{chat:?}");
    let (chat_id, source) = (text(&chat, "id").to_owned(), text(&chat, "workspaceId").to_owned());
    first_turn(&mut app, &phone, &chat_id, "fork-folder-key-0002");
    let folder = std::path::PathBuf::from(text(&workspace_record(&app, &source), "folderPath"));
    std::fs::write(folder.join("private.txt"), "only for the first chat").expect("a file of the first chat");

    let (status, forked) = fork(&phone, &chat_id, "fork-folder-key-0003");
    assert_eq!(status, 201, "{forked:?}");
    let copy = forked.get("chat").expect("the fork on the phone");
    let saved = app.state().services.chats.get(text(copy, "id")).expect("the store").expect("the fork");
    let own = saved.get("workspaceId").and_then(Value::as_str).expect("the fork's folder").to_owned();
    assert_ne!(own, source, "the fork does not share its source's private folder");
    let record = workspace_record(&app, &own);
    assert_eq!(record.get("noWorkspace"), Some(&Value::Bool(true)), "{record:?}");
    assert_eq!(text(&record, "permission"), "ask", "{record:?}");
    let own_folder = std::path::PathBuf::from(text(&record, "folderPath"));
    assert_eq!(std::fs::read_dir(&own_folder).expect("its folder").count(), 0, "it starts empty");
    app.wait_until("the window knows the folder", |app| app.state().workspaces.iter().any(|row| row.id == own));
    assert!(folder.join("private.txt").exists());
}

/// `blockedReason` and `workspaceMutationGate`: what holds a fork in the window holds the phone's too.
#[test]
fn a_phones_fork_waits_for_unsettled_pictures_and_for_a_changing_workspace() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, phone) = launch_and_pair();
    let chat_id = phone.create_chat("fork-refusal-key-001");
    first_turn(&mut app, &phone, &chat_id, "fork-refusal-key-002");
    let chats = |app: &AppHarness| app.state().services.chats.list(None).expect("the chats").len();
    let before = chats(&app);

    // Somebody is changing the workspace.
    let changing = app.state().workspace_changes.mutations.begin(&phone.workspace()).expect("the workspace is free");
    let (status, refused) = fork(&phone, &chat_id, "fork-refusal-key-003");
    assert!((400..500).contains(&status), "{status}: {refused:?}");
    drop(changing);

    // `render_artifact` staged a page that no saved reply holds yet.
    let pages = std::sync::Arc::clone(app.state().services.extensions.generative_ui_artifacts());
    let html = "<p>Weekly total</p>";
    let artifact = ChatHtmlArtifact {
        id: "page-1".to_owned(),
        title: "Weekly total".to_owned(),
        mime_type: "text/html".to_owned(),
        size: html.len() as u64,
        media_id: "media-1".to_owned(),
    };
    pages
        .stage(StageHtmlInput { chat_id: &chat_id, generation_id: "gen-9", model: None, artifact, html })
        .expect("stage the page");
    let (status, refused) = fork(&phone, &chat_id, "fork-refusal-key-004");
    assert!((400..500).contains(&status), "{status}: {refused:?}");
    assert_eq!(chats(&app), before, "nothing was copied");
    pages.commit(&chat_id, &["media-1"]).expect("the page is settled");

    let (status, forked) = fork(&phone, &chat_id, "fork-refusal-key-005");
    assert_eq!(status, 201, "{forked:?}");
    assert_eq!(chats(&app), before + 1);
}
