//! port-of: renderer/lib/stored-attachments.test.tsx

use aiden_json::{Value, json};
use aiden_protocol::{Attachment, AttachmentKind};
use aiden_transcript_core::stored_attachments::{
    ImageSource, attachments_with_bytes, inline_image_source, recorded_pixel_size,
};

const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

fn sha() -> String {
    "a".repeat(64)
}

fn stored(id: &str, extra: Value) -> Attachment {
    let base = json!({ "id": id, "name": format!("{id}.png"), "mimeType": "image/png", "kind": "image", "size": 70, "sha256": sha() });
    aiden_json::from_value(crate::support::merge(base, extra)).expect("attachment")
}

fn attachment(value: Value) -> Attachment {
    aiden_json::from_value(value).expect("attachment")
}

/// ts: a stored image draws from its private link at its recorded size
#[test]
fn a_stored_image_draws_from_its_private_link_at_its_recorded_size() {
    let url = format!("aiden-attachment://image/chat-1/{}", sha());
    let photo = stored("photo", json!({ "url": url, "width": 640, "height": 480 }));
    assert_eq!(inline_image_source(&photo), Some(ImageSource::Stored(url)));
    assert_eq!(recorded_pixel_size(&photo), Some((640.0, 480.0)));
}

/// ts: an image link from anywhere else is never drawn
#[test]
fn an_image_link_from_anywhere_else_is_never_drawn() {
    assert_eq!(inline_image_source(&stored("remote", json!({ "url": "https://example.com/tracker.png" }))), None);
    assert_eq!(inline_image_source(&stored("bare", json!({}))), None);
}

/// ts: reusing stored images loads their bytes and leaves out any that can no longer be read
#[test]
fn reusing_stored_images_loads_their_bytes_and_leaves_out_any_that_can_no_longer_be_read() {
    let mut loads = Vec::new();
    let text = attachment(
        json!({ "id": "notes", "name": "notes.md", "mimeType": "text/markdown", "kind": "text", "size": 3, "text": "# A" }),
    );
    let ready = attachments_with_bytes(
        "chat-1",
        &[
            stored("photo", json!({ "url": "aiden-attachment://image/chat-1/x", "width": 1, "height": 1 })),
            stored("gone", json!({})),
            text.clone(),
            stored("inline", json!({ "data": PNG })),
        ],
        |chat_id, attachment_id| {
            loads.push(format!("{chat_id}/{attachment_id}"));
            if attachment_id == "gone" { Err("missing") } else { Ok(PNG.to_owned()) }
        },
    );
    loads.sort();
    assert_eq!(loads, vec!["chat-1/gone", "chat-1/photo"]);
    assert_eq!(
        ready,
        vec![
            attachment(
                json!({ "id": "photo", "name": "photo.png", "mimeType": "image/png", "kind": "image", "size": 70, "data": PNG })
            ),
            text,
            attachment(
                json!({ "id": "inline", "name": "inline.png", "mimeType": "image/png", "kind": "image", "size": 70, "data": PNG })
            ),
        ]
    );
}

/// rust-only: a PDF comes back like an image (`renderer/lib/stored-attachments.ts:20` of v0.75.0).
#[test]
fn reusing_attachments_brings_a_pdf_back_with_its_bytes() {
    let pdf = attachment(
        json!({ "id": "pdf", "name": "report.pdf", "mimeType": "application/pdf", "kind": "document", "size": 9, "sha256": sha() }),
    );
    let photo = stored("photo", json!({ "data": PNG }));
    let both = [pdf, photo];
    let ready = attachments_with_bytes("chat-1", &both, |_, _| Ok::<_, ()>("JVBERi0xLjQ=".to_owned()));
    let kinds: Vec<_> = ready.iter().map(|a| (a.id.as_str(), a.kind, a.data.as_deref(), &a.sha256)).collect();
    assert_eq!(
        kinds,
        [
            ("pdf", AttachmentKind::Document, Some("JVBERi0xLjQ="), &None),
            ("photo", AttachmentKind::Image, Some(PNG), &None)
        ]
    );
    let gone = attachments_with_bytes("chat-1", &both, |_, _| Err("not read"));
    assert_eq!(gone.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["photo"]);
}
