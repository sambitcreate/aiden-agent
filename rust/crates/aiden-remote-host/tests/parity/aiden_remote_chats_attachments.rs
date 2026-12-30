//! port-of: main/services/aiden-remote-chats.test.ts
//!
//! The one-use Remote attachment store (`AidenRemoteAttachmentStore`) cases of the chat-service
//! suite: references bound to device, chat and expiry, upload leases fenced by revocation and chat
//! deletion, and restaging a fork's stored attachments.

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};

use aiden_json::{Value, json};
use aiden_remote_host::HostError;
use aiden_remote_host::attachments::{ATTACHMENT_TTL_MS, AttachmentStore, AttachmentStoreOptions};
use aiden_remote_proto::ErrorCode;
use aiden_testkit::pdf::pdf;
use base64::Engine as _;

const ONE_PIXEL_GIF: &str = "R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAUwAOw==";

fn code(error: &HostError) -> Option<ErrorCode> {
    error.code()
}

/// `randomId: () => \`att_${String(sequence++).padStart(43, fill)}\``.
fn padded_ids(fill: char, sequence: Arc<AtomicUsize>) -> Arc<dyn Fn() -> String + Send + Sync> {
    Arc::new(move || {
        let n = sequence.fetch_add(1, Ordering::SeqCst).to_string();
        format!("att_{}{n}", fill.to_string().repeat(43 - n.len()))
    })
}

fn id_of(projection: &Value) -> String {
    projection.get("id").and_then(Value::as_str).unwrap().to_owned()
}

fn text_upload(name: &str, text: &str) -> Value {
    json!({"name": name, "mimeType": "text/plain", "kind": "text", "text": text})
}

/// ts: attachment references enforce device, chat, expiry, revocation, dimensions, and capacity
#[test]
fn attachment_references_enforce_device_chat_expiry_revocation_dimensions_and_capacity() {
    let now = Arc::new(AtomicI64::new(20_000));
    let sequence = Arc::new(AtomicUsize::new(0));
    let clock = {
        let now = now.clone();
        Arc::new(move || now.load(Ordering::SeqCst)) as Arc<dyn Fn() -> i64 + Send + Sync>
    };
    let store = AttachmentStore::new(AttachmentStoreOptions {
        now: Some(clock.clone()),
        random_id: Some(padded_ids('B', sequence.clone())),
        max_entries: Some(2),
        ..AttachmentStoreOptions::default()
    });
    let first = store.upload("device-1", "chat-1", &text_upload("one.txt", "one")).unwrap();
    let first_id = json!([id_of(&first)]);
    assert_eq!(
        code(&store.consume("device-2", "chat-1", Some(&first_id)).unwrap_err()),
        Some(ErrorCode::HandleWrongDevice)
    );
    assert_eq!(
        code(&store.consume("device-1", "chat-2", Some(&first_id)).unwrap_err()),
        Some(ErrorCode::HandleInvalid)
    );
    assert_eq!(
        code(&store.consume("device-1", "chat-1", Some(&json!([id_of(&first), id_of(&first)]))).unwrap_err()),
        Some(ErrorCode::InvalidRequest)
    );
    let eleven: Vec<Value> =
        (0..11).map(|index| Value::from(format!("att_{}{index}", "D".repeat(43 - index.to_string().len())))).collect();
    assert_eq!(
        code(&store.consume("device-1", "chat-1", Some(&Value::Array(eleven))).unwrap_err()),
        Some(ErrorCode::InvalidRequest)
    );
    now.fetch_add(ATTACHMENT_TTL_MS, Ordering::SeqCst);
    assert_eq!(
        code(&store.consume("device-1", "chat-1", Some(&first_id)).unwrap_err()),
        Some(ErrorCode::HandleExpired)
    );

    let revoked = store.upload("device-1", "chat-1", &text_upload("revoked.txt", "private")).unwrap();
    store.revoke_device("device-1");
    assert_eq!(
        code(&store.consume("device-1", "chat-1", Some(&json!([id_of(&revoked)]))).unwrap_err()),
        Some(ErrorCode::HandleInvalid)
    );

    let mut oversized = vec![0u8; 24];
    oversized[..8].copy_from_slice(&[0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
    oversized[12..16].copy_from_slice(b"IHDR");
    oversized[16..20].copy_from_slice(&20_000u32.to_be_bytes());
    oversized[20..24].copy_from_slice(&1u32.to_be_bytes());
    let huge = json!({
        "name": "huge.png",
        "mimeType": "image/png",
        "kind": "image",
        "data": base64::engine::general_purpose::STANDARD.encode(&oversized),
    });
    assert_eq!(code(&store.upload("device-1", "chat-1", &huge).unwrap_err()), Some(ErrorCode::InvalidRequest));
    assert_eq!(
        code(&store.upload("device-1", "chat-1", &text_upload("../secret.txt", "secret")).unwrap_err()),
        Some(ErrorCode::InvalidRequest)
    );

    let capacity = AttachmentStore::new(AttachmentStoreOptions {
        now: Some(clock),
        random_id: Some(padded_ids('C', sequence)),
        max_entries: Some(1),
        ..AttachmentStoreOptions::default()
    });
    capacity.upload("device-1", "chat-1", &text_upload("first.txt", "first")).unwrap();
    assert_eq!(
        code(&capacity.upload("device-1", "chat-1", &text_upload("second.txt", "second")).unwrap_err()),
        Some(ErrorCode::HandleCapacity)
    );
}

/// ts: chat cleanup releases upload capacity across devices and preserves other chats
#[test]
fn chat_cleanup_releases_upload_capacity_across_devices_and_preserves_other_chats() {
    let store =
        AttachmentStore::new(AttachmentStoreOptions { max_entries: Some(3), ..AttachmentStoreOptions::default() });
    let input = json!({"kind": "text", "name": "private.txt", "mimeType": "text/plain", "text": "private"});
    let first = store.upload("device-1", "chat-1", &input).unwrap();
    let second = store.upload("device-2", "chat-1", &input).unwrap();
    let retained = store.upload("device-1", "chat-2", &input).unwrap();
    let finish = store.begin_chat_deletion("chat-1").unwrap();
    assert!(store.upload("device-1", "chat-1", &input).is_err());
    store.revoke_chat("chat-1");
    store.revoke_chat("chat-1");
    finish.finish();
    for (device, id) in [("device-1", id_of(&first)), ("device-2", id_of(&second))] {
        assert!(store.consume(device, "chat-1", Some(&json!([id]))).is_err());
    }
    let consumed = store.consume("device-1", "chat-2", Some(&json!([id_of(&retained)]))).unwrap().unwrap();
    assert_eq!(consumed[0].get("text").and_then(Value::as_str), Some("private"));
    store.upload("device-1", "chat-3", &input).unwrap();
    let next_deletion = store.begin_chat_deletion("chat-1").unwrap();
    finish.finish();
    assert!(store.begin_upload("device-1", "chat-1").is_err());
    next_deletion.finish();
}

/// ts: invalidated uploads remain bounded until their retained request bodies settle
#[test]
fn invalidated_uploads_remain_bounded_until_their_retained_request_bodies_settle() {
    let store = AttachmentStore::default();
    let leases: Vec<_> = (0..256).map(|_| store.begin_upload("device-1", "chat-1").unwrap()).collect();
    store.revoke_device("device-1");
    assert_eq!(
        store.begin_upload("device-2", "chat-2").err().as_ref().and_then(HostError::code),
        Some(ErrorCode::HandleCapacity)
    );
    for lease in &leases {
        assert!(lease.assert_current().is_err());
        lease.release();
    }
    store.begin_upload("device-2", "chat-2").unwrap().release();
}

/// ts: attachments that cannot be restaged are omitted without failing the rest
#[test]
fn attachments_that_cannot_be_restaged_are_omitted_without_failing_the_rest() {
    let sequence = Arc::new(AtomicUsize::new(0));
    let store = AttachmentStore::new(AttachmentStoreOptions {
        now: Some(Arc::new(|| 20_000)),
        random_id: Some(padded_ids('D', sequence)),
        ..AttachmentStoreOptions::default()
    });
    let text = |index: usize| {
        json!({
            "id": format!("stored-{index}"), "name": format!("note-{index}.txt"), "mimeType": "text/plain",
            "kind": "text", "size": 1.0, "text": "x",
        })
    };
    let broken = json!({
        "id": "stored-gif", "name": "old.gif", "mimeType": "image/gif", "kind": "image", "size": 35.0,
        "data": ONE_PIXEL_GIF,
    });
    let mut attachments = vec![broken];
    attachments.extend((0..11).map(text));

    let staged = store.stage("device-1", "fork-1", &attachments).unwrap();
    // One turn holds ten attachments; the unsupported image and the eleventh-plus are omitted.
    assert_eq!(staged.staged.len(), 9);
    assert_eq!(staged.omitted, 3);
    let names: Vec<&str> =
        staged.staged.iter().map(|projection| projection.get("name").and_then(Value::as_str).unwrap()).collect();
    let expected: Vec<String> = (0..9).map(|index| format!("note-{index}.txt")).collect();
    assert_eq!(names, expected);

    let deleting = store.begin_chat_deletion("fork-2").unwrap();
    let error = store.stage("device-1", "fork-2", &[text(0)]).unwrap_err();
    assert_eq!(code(&error), Some(ErrorCode::NotFound));
    assert_eq!(error.as_service_error().status, 404);
    deleting.finish();
}

/// Phones keep out PDFs on purpose: the contract (docs/aiden-remote-api-v1.md) knows images and text.
/// A PDF is refused as an upload and left out of what a fork stages.
#[test]
fn a_pdf_is_no_upload_and_no_fork_stages_one() {
    let store = AttachmentStore::new(AttachmentStoreOptions::default());
    let bytes = pdf(&["The plan"]);
    let data = base64::engine::general_purpose::STANDARD.encode(&bytes);
    for upload in [
        json!({ "name": "a.pdf", "mimeType": "application/pdf", "kind": "document", "data": data }),
        json!({ "name": "a.pdf", "mimeType": "application/pdf", "kind": "image", "data": data }),
        json!({ "name": "a.pdf", "mimeType": "image/png", "kind": "image", "data": data }),
        json!({ "name": "a.pdf", "mimeType": "application/pdf", "kind": "text", "text": "words" }),
    ] {
        assert_eq!(code(&store.upload("device", "chat", &upload).unwrap_err()), Some(ErrorCode::InvalidRequest));
    }
    let kept = json!({
        "id": "stored", "name": "a.pdf", "mimeType": "application/pdf", "kind": "document", "size": bytes.len(),
        "data": data,
    });
    let staged = store.stage("device", "fork", &[kept]).unwrap();
    assert_eq!((staged.staged.len(), staged.omitted), (0, 1));
}
