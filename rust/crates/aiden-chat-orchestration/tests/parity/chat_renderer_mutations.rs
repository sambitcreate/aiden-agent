//! port-of: main/handlers/chat-renderer-mutations.test.ts
//!
//! The image-read case. What the window may do to a chat is in
//! `aiden-desktop/tests/e2e/chat_renderer_mutations.rs`, on the real app.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_chat_orchestration::admission::{ChatTurnAdmission, ChatTurnAdmissionOptions};
use aiden_chat_orchestration::renderer_mutations::{
    RendererChatMutationDeps, RendererChatMutations, RendererDocumentOwner,
};
use aiden_chats::renderer::chat_for_renderer;
use aiden_chats::store::{ChatStore, ChatStoreOptions, NewChat};
use aiden_chats::{ChatImageStore, ChatReadMarkerStore, image_sha256, mark_chat_read_through};
use aiden_core::RandomIds;
use aiden_json::{Object, Value, json};
use base64::Engine as _;

mod take_back;

const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";

/// ts: renderer sends, model changes, renames, opens, read markers and deletes read zero stored image files
#[test]
fn sends_model_changes_renames_opens_read_markers_and_deletes_read_zero_stored_image_files() {
    let dir = tempfile::tempdir().unwrap();
    let chats = dir.path().join("chats");
    std::fs::create_dir_all(&chats).unwrap();
    let reads = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&reads);
    let images = ChatImageStore::new(&chats, None, None).with_read_hook(Arc::new(move || {
        counter.fetch_add(1, Ordering::SeqCst);
    }));
    let options = ChatStoreOptions { images: Some(Arc::new(images)), ..ChatStoreOptions::default() };
    let store = Arc::new(ChatStore::new(&chats, options));
    store.create(NewChat { id: Some("regular-chat".to_owned()), ..NewChat::default() }).unwrap();
    let mutations = RendererChatMutations::new(RendererChatMutationDeps {
        store: store.clone(),
        admission: ChatTurnAdmission::new(ChatTurnAdmissionOptions::default()),
        ids: Arc::new(RandomIds),
        unresolved_gui_artifact_message: Arc::new(|_| None),
        artifact_recovery_message: Arc::new(|message, _| message.to_owned()),
        chat_generating: Arc::new(|_| false),
        workspace_exists: Arc::new(|_| true),
    });
    let owner = RendererDocumentOwner::new("renderer:document-1");
    let append = |message: Value, turn: &str| {
        let meta = json!({ "providerId": "openrouter", "model": "model-a", "turnId": turn });
        let pending = mutations.begin_append(&owner, Some(&json!("regular-chat")), Some(&message), Some(&meta));
        let frame = pending.unwrap().commit_leased().unwrap();
        drop(frame.lease.release());
        frame.chat
    };

    let bytes = base64::engine::general_purpose::STANDARD.decode(PNG).unwrap();
    let first = append(
        json!({
            "role": "user",
            "content": "Check this element",
            "attachments": [{
                "id": "grab-thumb_1", "name": "grab-thumb_1.png", "mimeType": "image/png", "kind": "image",
                "size": bytes.len(), "data": PNG
            }]
        }),
        "turn-img-1",
    );
    let second = append(json!({ "role": "user", "content": "Follow-up prompt without images" }), "turn-img-2");
    let changed =
        store.set_chat_model_selection("regular-chat", "openrouter", "model-b", None, Some(Some("high"))).unwrap();
    store.rename("regular-chat", "Image thread", None).unwrap();
    let opened = store.get_with_image_references("regular-chat").unwrap().unwrap();
    let markers = ChatReadMarkerStore::new(dir.path(), None, None);
    let messages = opened.get("messages").and_then(Value::as_array).unwrap();
    assert!(mark_chat_read_through(&markers, Some(("regular-chat", messages)), None).unwrap());
    store.remove("regular-chat").unwrap();

    assert_eq!(reads.load(Ordering::SeqCst), 0, "stored image bytes were read");
    let expected = format!("aiden-attachment://image/regular-chat/{}", image_sha256(&bytes));
    for chat in [first, second, chat_for_renderer(&changed), chat_for_renderer(&opened)] {
        let image = first_image(&chat);
        assert_eq!(image.get("data"), None);
        assert_eq!(image.get("url").and_then(Value::as_str), Some(expected.as_str()));
        assert_eq!((image.get("width"), image.get("height")), (Some(&json!(1)), Some(&json!(1))));
    }
}

/// rust-only: #1161: chats:takeBackUserMessage rolls back a trailing user message and ignores non-trailing ones
#[test]
fn a_trailing_prompt_is_taken_back_once_and_only_by_the_live_document() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(ChatStore::new(dir.path(), ChatStoreOptions::default()));
    store.create(NewChat { id: Some("regular-chat".to_owned()), ..NewChat::default() }).unwrap();
    let mutations = RendererChatMutations::new(RendererChatMutationDeps {
        store: store.clone(),
        admission: ChatTurnAdmission::new(ChatTurnAdmissionOptions::default()),
        ids: Arc::new(RandomIds),
        unresolved_gui_artifact_message: Arc::new(|_| None),
        artifact_recovery_message: Arc::new(|message, _| message.to_owned()),
        chat_generating: Arc::new(|_| false),
        workspace_exists: Arc::new(|_| true),
    });
    let owner = RendererDocumentOwner::new("renderer:document-1");
    let message = json!({ "role": "user", "content": "Taken back" });
    let meta = json!({ "providerId": "openrouter", "model": "model-a", "turnId": "turn-takeback-1" });
    let pending = mutations.begin_append(&owner, Some(&json!("regular-chat")), Some(&message), Some(&meta));
    let sent = pending.unwrap().commit_leased().unwrap();
    drop(sent.lease.release());

    let gone = RendererDocumentOwner::new("renderer:document-0");
    gone.invalidate();
    let refused = mutations.take_back_user_message(&gone, "regular-chat", &sent.message_id).unwrap_err();
    assert_eq!(refused.0, "Chat messages require the active application document.");

    let taken = mutations.take_back_user_message(&owner, "regular-chat", &sent.message_id).unwrap().unwrap();
    assert_eq!(taken.get("messages").and_then(Value::as_array).map(Vec::len), Some(0));
    // The message is already gone.
    assert_eq!(mutations.take_back_user_message(&owner, "regular-chat", &sent.message_id).unwrap(), None);
}

fn first_image(chat: &Object) -> Object {
    let message = &chat.get("messages").and_then(Value::as_array).unwrap()[0];
    message.get("attachments").and_then(Value::as_array).unwrap()[0].as_object().cloned().unwrap()
}
