//! A chat the newest Electron app wrote, used in this app: what it holds stays in the chat file.
//!
//! `fixtures/electron-pdf-and-checkpoint-chat.json` is the file main's `createChatStore` at
//! `2edd2fadf5` wrote for a prompt with a picture, a PDF and a picture, and a reply with a Git
//! checkpoint. The attachment rules are `main/services/attachment-contract.ts:166-195`, the
//! checkpoint's are `renderer/shared/turn-checkpoints.ts:146-195`.

use std::fs;
use std::path::Path;
use std::sync::Arc;

use aiden_chats::{
    AppendMeta, CHAT_IMAGES_DIRECTORY, ChatImageStore, ChatStore, NewChat, image_sha256, project_aiden_chat_export,
};
use aiden_json::{Object, Value, json};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;

use crate::support::{Scratch, id, messages, store};

const CHAT: &str = "electron-chat";
const FILE: &str = include_str!("../fixtures/electron-pdf-and-checkpoint-chat.json");
const FRONT: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";
const BACK: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
const PDF: &[u8] = b"%PDF-1.4\n1 0 obj\n<< /Type /Catalog >>\nendobj\ntrailer\n<< /Root 1 0 R >>\n%%EOF\n";
/// A word that appears only in what this build does not know.
const CANARY: &str = "from-a-newer-aiden";

fn files() -> [Vec<u8>; 3] {
    [STANDARD.decode(FRONT).unwrap(), PDF.to_vec(), STANDARD.decode(BACK).unwrap()]
}

/// The chat folder Electron left: the chat, and the files its attachments name.
fn install(dir: &Path, chat: &Value) -> Arc<ChatStore> {
    let blobs = ChatImageStore::new(dir, None, None);
    for bytes in files() {
        blobs.put(&bytes).unwrap();
    }
    fs::write(dir.join(format!("{CHAT}.json")), aiden_json::to_string(chat)).unwrap();
    store(dir)
}

fn electron_chat() -> Value {
    aiden_json::parse(FILE).unwrap()
}

/// Electron's chat with a message field and an attachment kind only a later version knows.
fn later_chat() -> Value {
    let mut chat = electron_chat();
    let list = chat.as_object_mut().unwrap().get_mut("messages").unwrap().as_array_mut().unwrap();
    for message in list.iter_mut() {
        message.as_object_mut().unwrap().insert("mood", json!({ "version": 9, "note": CANARY, "sizes": [1, 2.5] }));
    }
    let attachments = list[0].as_object_mut().unwrap().get_mut("attachments").unwrap().as_array_mut().unwrap();
    attachments.insert(1, later_attachment());
    chat
}

fn later_attachment() -> Value {
    json!({ "id": "clip", "name": CANARY, "kind": "video", "poster": { "sha256": image_sha256(b"clip") } })
}

fn on_disk(dir: &Path, chat_id: &str) -> Vec<Value> {
    let text = fs::read_to_string(dir.join(format!("{chat_id}.json"))).unwrap();
    messages(aiden_json::parse(&text).unwrap().as_object().unwrap())
}

fn say(store: &ChatStore, chat_id: &str) {
    store.append_message(chat_id, &json!({ "role": "user", "content": "Go on" }), AppendMeta::default()).unwrap();
}

/// Every stored file, as if Electron had written it long ago.
fn stored_files(dir: &Path) -> Vec<String> {
    let mut names = Vec::new();
    for shard in fs::read_dir(dir.join(CHAT_IMAGES_DIRECTORY)).unwrap().flatten().filter(|s| s.path().is_dir()) {
        for file in fs::read_dir(shard.path()).unwrap().flatten() {
            let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1);
            let times = fs::FileTimes::new().set_modified(old);
            fs::File::options().write(true).open(file.path()).unwrap().set_times(times).unwrap();
            names.push(file.file_name().to_string_lossy().into_owned());
        }
    }
    names.sort();
    names
}

fn sorted(hashes: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut hashes: Vec<String> = hashes.into_iter().collect();
    hashes.sort();
    hashes
}

/// Deletes a chat and lets the clean-up run as the next start does.
fn delete_and_clean_up(dir: &Path, chat_id: &str) -> Vec<String> {
    store(dir).remove(chat_id).unwrap();
    stored_files(dir);
    store(dir).sweep_unused_images(true).unwrap();
    stored_files(dir)
}

/// rust-only: a chat file as 2edd2fadf5 writes it (#1202, #1229)
#[test]
fn a_message_and_a_rename_keep_the_pdf_the_pictures_and_the_checkpoint() {
    let dir = Scratch::new("aiden-newer-chat-");
    let chat = electron_chat();
    let before = messages(chat.as_object().unwrap());
    let chats = install(dir.path(), &chat);

    let read = messages(&chats.get_with_image_references(CHAT).unwrap().unwrap());
    assert_eq!(read, before, "read");
    say(&chats, CHAT);
    assert_eq!(on_disk(dir.path(), CHAT)[..2], before[..], "after a message");
    chats.rename(CHAT, "Renamed", None).unwrap();
    assert_eq!(on_disk(dir.path(), CHAT)[..2], before[..], "after a rename");
}

/// rust-only: a chat file as 2edd2fadf5 writes it (#1202, #1229)
#[test]
fn a_copy_and_a_fork_carry_the_pdf_and_leave_the_checkpoint_with_its_own_chat() {
    let dir = Scratch::new("aiden-newer-chat-");
    let chat = electron_chat();
    let before = messages(chat.as_object().unwrap());
    let chats = install(dir.path(), &chat);
    for fork_at in [None, Some(("reply", "after"))] {
        let copy = chats.copy_visible_history(CHAT, "default", fork_at).unwrap();
        let copied = on_disk(dir.path(), &id(&copy));
        assert_eq!(copied[0].get("attachments"), before[0].get("attachments"), "{fork_at:?}");
        assert_eq!(copied[1].get("turnCheckpoint"), None, "{fork_at:?}");
    }
    assert_eq!(on_disk(dir.path(), CHAT), before);
}

/// rust-only: a chat file as 2edd2fadf5 writes it (#1202)
#[test]
fn the_clean_up_leaves_a_pdf_until_its_last_chat_is_gone() {
    let dir = Scratch::new("aiden-newer-chat-");
    let chats = install(dir.path(), &electron_chat());
    say(&chats, CHAT);
    let copy = id(&chats.copy_visible_history(CHAT, "default", None).unwrap());
    let other = id(&chats.create(NewChat::default()).unwrap());
    let all = sorted(files().iter().map(|bytes| image_sha256(bytes)));

    assert_eq!(delete_and_clean_up(dir.path(), &other), all, "another chat deleted");
    assert_eq!(delete_and_clean_up(dir.path(), CHAT), all, "the copy still has them");
    assert_eq!(delete_and_clean_up(dir.path(), &copy), Vec::<String>::new(), "no chat left");
}

/// rust-only: a chat file as 2edd2fadf5 writes it (#1202, #1229); expected value from its `projectAidenChatExport`
#[test]
fn an_export_carries_the_pdf_inline_and_no_checkpoint() {
    let dir = Scratch::new("aiden-newer-chat-");
    let chats = install(dir.path(), &electron_chat());
    let chat = chats.get_with_all_files(CHAT).unwrap().unwrap();
    let exported = project_aiden_chat_export(&chat).unwrap();
    let exported = messages(exported.get("chat").unwrap().as_object().unwrap());
    let picture = |id: &str, data: &str| json!({ "id": id, "name": format!("{id}.png"), "mimeType": "image/png", "kind": "image", "size": 70, "data": data });
    let pdf = json!({ "id": "report", "name": "report.pdf", "mimeType": "application/pdf", "kind": "document",
        "size": PDF.len(), "data": STANDARD.encode(PDF) });
    assert_eq!(exported[0].get("attachments"), Some(&json!([picture("front", FRONT), pdf, picture("back", BACK)])));
    assert_eq!(exported[1].get("turnCheckpoint"), None);

    // A PDF whose file is gone is left out, as a picture is.
    fs::remove_dir_all(dir.join(CHAT_IMAGES_DIRECTORY).join(&image_sha256(PDF)[..2])).unwrap();
    let exported = project_aiden_chat_export(&chats.get_with_all_files(CHAT).unwrap().unwrap()).unwrap();
    let exported = messages(exported.get("chat").unwrap().as_object().unwrap());
    assert_eq!(exported[0].get("attachments").unwrap().as_array().unwrap().len(), 2);
}

/// rust-only: a chat file as 2edd2fadf5 writes it (#1202); chat-store-core.ts:1476-1488
#[test]
fn a_pdf_still_inside_the_chat_file_moves_to_its_own_file() {
    let dir = Scratch::new("aiden-newer-chat-");
    let mut chat = electron_chat();
    let stored = {
        let list = chat.as_object_mut().unwrap().get_mut("messages").unwrap().as_array_mut().unwrap();
        let pdf = &mut list[0].as_object_mut().unwrap().get_mut("attachments").unwrap().as_array_mut().unwrap()[1];
        let stored = pdf.clone();
        let pdf = pdf.as_object_mut().unwrap();
        pdf.remove("sha256");
        pdf.insert("data", STANDARD.encode(PDF).into());
        stored
    };
    let chats = install(dir.path(), &chat);
    fs::remove_dir_all(dir.join(CHAT_IMAGES_DIRECTORY)).unwrap();
    // The pictures' files are gone as well; only the PDF is written.
    say(&chats, CHAT);
    assert_eq!(on_disk(dir.path(), CHAT)[0].get("attachments").unwrap().as_array().unwrap()[1], stored);
    assert_eq!(stored_files(dir.path()), [image_sha256(PDF)]);
}

/// rust-only: a later Electron version's fields (P0-CHAT-FIELDS)
#[test]
fn what_a_later_version_wrote_stays_in_the_chat_file_through_every_write() {
    let dir = Scratch::new("aiden-newer-chat-");
    let chat = later_chat();
    let before = messages(chat.as_object().unwrap());
    let chats = install(dir.path(), &chat);
    ChatImageStore::new(dir.path(), None, None).put(b"clip").unwrap();

    say(&chats, CHAT);
    chats.rename(CHAT, "Renamed", None).unwrap();
    chats.set_chat_model_selection(CHAT, "p", "m", None, None).unwrap();
    assert_eq!(on_disk(dir.path(), CHAT)[..2], before[..]);
    // A second process reads the same file.
    let again = store(dir.path());
    again.move_to_workspace(CHAT, "other").unwrap();
    assert_eq!(on_disk(dir.path(), CHAT)[..2], before[..]);

    // The attachment's own file is in use as long as a chat names it.
    let copy = id(&again.copy_visible_history(CHAT, "default", None).unwrap());
    let copied = on_disk(dir.path(), &copy);
    assert_eq!(copied[0].get("attachments"), before[0].get("attachments"));
    assert_eq!(copied[0].get("mood"), None, "a copy takes what the chat shows, not a turn's own records");
    let all = sorted(files().iter().map(|bytes| image_sha256(bytes)).chain([image_sha256(b"clip")]));
    assert_eq!(delete_and_clean_up(dir.path(), CHAT), all);

    // Clearing the chat clears it all.
    let last = store(dir.path());
    last.clear_messages(&copy).unwrap();
    assert_eq!(on_disk(dir.path(), &copy), Vec::<Value>::new());
}

/// rust-only: a later Electron version's fields (P0-CHAT-FIELDS)
#[test]
fn nothing_a_later_version_wrote_leaves_the_store() {
    let dir = Scratch::new("aiden-newer-chat-");
    let chats = install(dir.path(), &later_chat());
    let silent = |what: &str, chat: &Object| {
        assert!(!aiden_json::to_string(&Value::Object(chat.clone())).contains(CANARY), "{what}");
    };
    silent("get", &chats.get(CHAT).unwrap().unwrap());
    silent("references", &chats.get_with_image_references(CHAT).unwrap().unwrap());
    silent("shared", &chats.get_shared(CHAT).unwrap().unwrap());
    silent("export", &chats.get_with_all_files(CHAT).unwrap().unwrap());
    let appended =
        chats.append_message(CHAT, &json!({ "role": "user", "content": "Go on" }), AppendMeta::default()).unwrap();
    silent("append", &appended);
    silent("rename", &chats.rename(CHAT, "Renamed", None).unwrap());
    silent("window", &chats.renderer_chat(&appended));
    silent("copy", &chats.copy_visible_history(CHAT, "default", None).unwrap());
    for row in chats.list(None).unwrap() {
        silent("index", &row);
    }
    // And no caller can write one: only what is already in a chat file is kept.
    let message = json!({ "role": "user", "content": "x", "mood": CANARY, "attachments": [later_attachment()] });
    chats.append_message(CHAT, &message, AppendMeta::default()).unwrap();
    let last = on_disk(dir.path(), CHAT).pop().unwrap();
    assert!(!aiden_json::to_string(&last).contains(CANARY));
}

/// rust-only: a later Electron version's fields (P0-CHAT-FIELDS)
#[test]
fn a_document_this_build_cannot_check_is_kept_but_not_shown_and_takes_nothing_with_it() {
    let dir = Scratch::new("aiden-newer-chat-");
    let mut chat = electron_chat();
    let sheet = json!({ "id": "sheet", "name": "sheet.xlsx", "mimeType": "application/vnd.ms-excel",
        "kind": "document", "size": 12, "sha256": image_sha256(b"sheet") });
    let large = json!({ "id": "large", "name": "large.pdf", "mimeType": "application/pdf",
        "kind": "document", "size": 8 * 1024 * 1024 + 1, "sha256": image_sha256(b"large") });
    {
        let list = chat.as_object_mut().unwrap().get_mut("messages").unwrap().as_array_mut().unwrap();
        let attachments = list[0].as_object_mut().unwrap().get_mut("attachments").unwrap().as_array_mut().unwrap();
        attachments.insert(0, sheet);
        attachments.push(large);
    }
    let before = messages(chat.as_object().unwrap());
    let chats = install(dir.path(), &chat);
    say(&chats, CHAT);
    assert_eq!(on_disk(dir.path(), CHAT)[..2], before[..]);
    let shown = messages(&chats.get_with_image_references(CHAT).unwrap().unwrap());
    let shown: Vec<&str> = shown[0]
        .get("attachments")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter_map(|a| a.get("id").and_then(Value::as_str))
        .collect();
    assert_eq!(shown, ["front", "report", "back"]);
}

/// rust-only: a later Electron version's fields (P0-CHAT-FIELDS)
#[test]
fn private_provider_errors_and_oversized_data_are_not_kept() {
    let dir = Scratch::new("aiden-newer-chat-");
    let mut chat = later_chat();
    {
        let list = chat.as_object_mut().unwrap().get_mut("messages").unwrap().as_array_mut().unwrap();
        let reply = list[1].as_object_mut().unwrap();
        reply.insert("diagnostics", "private".into());
        reply.insert("errorMessage", "private".into());
        reply.insert("huge", "x".repeat(16 * 1024 * 1024).into());
        let attachments = list[0].as_object_mut().unwrap().get_mut("attachments").unwrap().as_array_mut().unwrap();
        for _ in 0..30 {
            attachments.push(later_attachment());
        }
    }
    let chats = install(dir.path(), &chat);
    say(&chats, CHAT);
    let kept = on_disk(dir.path(), CHAT);
    let mut keys: Vec<&str> = kept[1].as_object().unwrap().keys().map(|k| k.as_ref()).collect();
    keys.sort_unstable();
    assert_eq!(keys, ["content", "createdAt", "id", "model", "mood", "role", "turnCheckpoint"]);
    assert_eq!(kept[0].get("attachments").unwrap().as_array().unwrap().len(), 3 + 20);
}
