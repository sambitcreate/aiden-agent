//! rust-only: a chat the newest Electron app wrote (a PDF between two pictures, a reply with a Git
//! checkpoint, and parts only a later version knows), opened, continued, exported and forked here.

use std::fs;
use std::path::{Path, PathBuf};

use aiden_chats::store::NewChat;
use aiden_e2e::{AppHarness, Options};
use aiden_shell_core::route::Route;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};

const CHAT: &str = "electron-chat";
/// Written by main's `createChatStore` at 2edd2fadf5; see aiden-chats `newer_electron_chats.rs`.
const FILE: &str =
    include_str!("../../../../../crates/aiden-chats/tests/fixtures/electron-pdf-and-checkpoint-chat.json");
const FRONT: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";
const BACK: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
const PDF: &[u8] = b"%PDF-1.4\n1 0 obj\n<< /Type /Catalog >>\nendobj\ntrailer\n<< /Root 1 0 R >>\n%%EOF\n";
const CANARY: &str = "from-a-newer-aiden";

fn read(path: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(path).expect("chat file")).expect("chat json")
}

fn replies(chat: &Value) -> usize {
    chat["messages"].as_array().expect("messages").iter().filter(|m| m["role"] == "assistant").count()
}

/// Puts Electron's chat and its files where the app keeps its chats; returns the chat file.
fn install(app: &mut AppHarness) -> (PathBuf, Vec<Value>) {
    let chats = &app.state().services.chats;
    let created = chats
        .create(NewChat {
            id: Some(CHAT.to_owned()),
            title: Some("Quarterly report".to_owned()),
            provider_id: Some(aiden_fake_provider::LM_STUDIO_PROVIDER_ID.to_owned()),
            model: Some(aiden_fake_provider::E2E_MODEL_ID.to_owned()),
            ..Default::default()
        })
        .expect("chat");
    for bytes in [STANDARD.decode(FRONT).expect("png"), PDF.to_vec(), STANDARD.decode(BACK).expect("png")] {
        chats.images().put(&bytes).expect("stored file");
    }
    let mut chat: Value = serde_json::from_str(FILE).expect("fixture");
    for key in ["workspaceId", "providerId", "model"] {
        if let Some(value) = created.get(key).and_then(aiden_json::Value::as_str) {
            chat[key] = value.into();
        }
    }
    chat["messages"][0]["mood"] = json!({ "note": CANARY });
    let attachments = chat["messages"][0]["attachments"].as_array_mut().expect("attachments");
    attachments.push(json!({ "id": "clip", "name": CANARY, "kind": "video" }));
    let file = app.paths().user_data.join("chats").join(format!("{CHAT}.json"));
    fs::write(&file, chat.to_string()).expect("install the chat");
    app.h.update(|s, _| {
        s.reload_chats();
        s.navigate(Route::Chat { chat_id: CHAT.to_owned() });
    });
    app.pump();
    (file, chat["messages"].as_array().expect("messages").clone())
}

#[test]
fn a_chat_with_a_pdf_and_a_checkpoint_is_continued_exported_and_edited_without_losing_either() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    let (file, before) = install(&mut app);

    app.wait_until("the PDF's card", |a| a.has_text("report.pdf"));
    assert!(!app.has_text_containing(CANARY));

    app.send("What does it say?");
    app.wait_until("the reply is saved", |_| replies(&read(&file)) == 2);
    assert_eq!(read(&file)["messages"].as_array().expect("messages")[..2], before[..]);

    // The model reads no PDF, and this one has no text: it hears why.
    let sent: String = app.provider.requests().iter().map(|request| aiden_json::to_string(&request.body)).collect();
    assert!(sent.contains(r#"[PDF attachment notice: \"report.pdf\" contains no selectable text"#));
    assert!(!sent.contains(&STANDARD.encode(PDF)) && !sent.contains(CANARY) && !sent.contains("refs/aiden"));

    let destination = app.root().join("exported.aiden-chat.json");
    app.send("/export");
    app.wait_until("the save dialog", |a| a.has_text_containing("Exporting chat…"));
    app.answer_file_dialog(Some(destination.clone()));
    app.wait_until("exported", |a| a.state().live_toasts().iter().any(|t| t == "Aiden chat exported"));
    let exported = read(&destination);
    let attachments = exported["chat"]["messages"][0]["attachments"].as_array().expect("attachments");
    assert_eq!(attachments.len(), 3);
    assert_eq!(attachments[1]["data"], STANDARD.encode(PDF).as_str());
    let exported = exported.to_string();
    assert!(!exported.contains(CANARY) && !exported.contains("refs/aiden"));

    // The prompt can be edited with its files; the kind nobody knows here stays in the chat.
    let edit = app.all("button").into_iter().find(|n| n.name() == Some("Edit in fork")).expect("Edit in fork");
    let key = edit.info.key.clone().expect("key");
    app.h.focus(&key);
    app.h.press("Space");
    app.pump();
    app.wait_until("the prompt is in the composer", |a| a.state().composer.edit.text == "Read these");
    let names: Vec<String> = app.state().composer.attachments.iter().map(|a| a.name.as_str().to_owned()).collect();
    assert_eq!(names, ["front.png", "report.pdf", "back.png"]);
    assert_eq!(read(&file)["messages"].as_array().expect("messages")[..2], before[..]);
}
