//! rust-only: a phone on a server whose chat the newest Electron app wrote (a PDF between two
//! pictures, a reply with a Git checkpoint, and parts only a later version knows).

use std::fs;

use aiden_json::{Value, json};
use aiden_remote_proto::dto;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;

use crate::core_flow::{events_until_end, get, messages, ok, post};
use crate::support::{Served, WORKSPACE_ID, text};

const CHAT: &str = "electron-chat";
/// Written by main's `createChatStore` at 2edd2fadf5; see aiden-chats `newer_electron_chats.rs`.
const FILE: &str = include_str!("../../../../crates/aiden-chats/tests/fixtures/electron-pdf-and-checkpoint-chat.json");
const FRONT: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";
const BACK: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
const PDF: &[u8] = b"%PDF-1.4\n1 0 obj\n<< /Type /Catalog >>\nendobj\ntrailer\n<< /Root 1 0 R >>\n%%EOF\n";
const CANARY: &str = "from-a-newer-aiden";

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_phone_reads_continues_and_forks_it_and_the_chat_file_keeps_everything() {
    let mut served = Served::start().await;
    let folder = served.profile.user_data.join("chats");
    let file = |id: &str| folder.join(format!("{id}.json"));
    let store = aiden_chats::store::ChatStore::new(folder.clone(), Default::default());
    let new = aiden_chats::store::NewChat { id: Some(CHAT.to_owned()), ..Default::default() };
    store.create(new).unwrap();
    for bytes in [STANDARD.decode(FRONT).unwrap(), PDF.to_vec(), STANDARD.decode(BACK).unwrap()] {
        store.images().put(&bytes).unwrap();
    }
    let mut chat = aiden_json::parse(FILE).unwrap();
    let record = chat.as_object_mut().unwrap();
    record.insert("workspaceId", WORKSPACE_ID.into());
    record.insert("providerId", aiden_fake_provider::LM_STUDIO_PROVIDER_ID.into());
    record.insert("model", aiden_fake_provider::E2E_MODEL_ID.into());
    let prompt = record.get_mut("messages").unwrap().as_array_mut().unwrap()[0].as_object_mut().unwrap();
    prompt.insert("mood", CANARY.into());
    let attachments = prompt.get_mut("attachments").unwrap().as_array_mut().unwrap();
    attachments.push(json!({ "id": "clip", "name": CANARY, "kind": "video" }));
    let before = messages(&chat);
    fs::write(file(CHAT), aiden_json::to_string(&chat)).unwrap();
    let on_disk = |id: &str| messages(&aiden_json::parse(&fs::read_to_string(file(id)).unwrap()).unwrap());

    let (_device, credential) = crate::revocation::pair_device(&served, "Files iPhone").await;
    let client = &served.client;
    let read = ok(&get(client, &format!("/chats/{CHAT}"), &credential).await, 200, "chat");
    // The phone's own parser refuses a whole chat for an attachment kind it does not know.
    dto::parse_chat_projection(&read).unwrap();
    let shown = messages(&read)[0].get("attachments").and_then(Value::as_array).cloned().unwrap();
    // The PDF is listed by name (`aiden-remote-chats.ts:593-606`), as a file of a kind that phones know.
    let shown: Vec<_> = shown.iter().map(|a| ["name", "kind", "mimeType"].map(|key| text(a, key)).join(" ")).collect();
    assert_eq!(shown[1], "report.pdf text application/pdf", "{shown:?}");
    assert_eq!(shown.len(), 3, "{shown:?}");
    let sent = aiden_json::to_string(&read);
    assert!(!sent.contains(CANARY) && !sent.contains("refs/aiden") && !sent.contains(&STANDARD.encode(PDF)), "{sent}");

    let body = json!({"text": "What does it say?"});
    let turn = post(client, &format!("/chats/{CHAT}/turns"), &credential, "turn-newer-key-000001", &body).await;
    let stream = text(&ok(&turn, 202, "turn"), "streamId");
    events_until_end(client, &credential, &stream).await;
    assert_eq!(on_disk(CHAT).len(), 4);
    assert_eq!(on_disk(CHAT)[..2], before[..]);
    let asked: String = served.provider.requests().iter().map(|request| aiden_json::to_string(&request.body)).collect();
    assert!(asked.contains("What does it say?"));
    assert!(asked.contains(r#"[PDF attachment notice: \"report.pdf\" contains no selectable text"#));
    assert!(!asked.contains(&STANDARD.encode(PDF)) && !asked.contains(CANARY) && !asked.contains("refs/aiden"));

    let read = ok(&get(client, &format!("/chats/{CHAT}"), &credential).await, 200, "chat");
    let cut = json!({"messageId": "reply", "position": "after"});
    let revision = text(&read, "revision");
    let forked = crate::core_flow::fork_at(client, &credential, CHAT, &revision, "fork-newer-key-000001", &cut).await;
    let copy = text(ok(&forked, 201, "fork").get("chat").unwrap(), "id");
    assert_eq!(on_disk(&copy)[0].get("attachments"), before[0].get("attachments"));
    assert_eq!(on_disk(&copy)[1].get("turnCheckpoint"), None);
    served.stop().await;
}
