//! port-of: renderer/lib/composer-attachment-operation.test.ts

use aiden_composer_core::attach::{AttachmentOperation, accept_composer_attachments};
use aiden_json::json;
use aiden_protocol::{Attachment, AttachmentKind};
use aiden_shared::attachment_contract::MAX_ATTACHMENT_INLINE_BYTES;

fn text(id: &str, value: &str) -> Attachment {
    aiden_json::from_value(json!({
        "id": id, "kind": "text", "name": format!("{id}.txt"), "mimeType": "text/plain",
        "size": value.encode_utf16().count(), "text": value,
    }))
    .expect("text")
}

fn image(id: &str, size: u64) -> Attachment {
    aiden_json::from_value(json!({
        "id": id, "kind": "image", "name": format!("{id}.png"), "mimeType": "image/png", "size": size,
        "data": "ignored-in-capacity-test",
    }))
    .expect("image")
}

const EIGHT_MB: u64 = 8 * 1024 * 1024;

fn ids(list: &[Attachment]) -> Vec<&str> {
    list.iter().map(|a| a.id.as_str()).collect()
}

/// ts: pending completion checks slots consumed by a browser annotation
#[test]
fn pending_completion_checks_slots_consumed_by_a_browser_annotation() {
    let mut current: Vec<Attachment> = (0..18).map(|i| text(&i.to_string(), "context")).collect();
    let pending = vec![text("picked-1", "context"), text("picked-2", "context")];
    current.push(text("annotation", "context"));
    let accepted = accept_composer_attachments(&current, &pending, true);
    assert_eq!(ids(&accepted), vec!["picked-1"]);
    assert_eq!(current.len() + accepted.len(), 20);
    assert_eq!(current.last().map(|a| a.id.as_str()), Some("annotation"));
}

/// ts: pending completion checks bytes restored by a failed send
#[test]
fn pending_completion_checks_bytes_restored_by_a_failed_send() {
    let pending = vec![image("picked", EIGHT_MB), text("small", "hello")];
    let restored = vec![image("restored-1", EIGHT_MB), image("restored-2", EIGHT_MB - 5)];
    assert_eq!(accept_composer_attachments(&restored, &pending, true), vec![text("small", "hello")]);
    assert!(
        accept_composer_attachments(&[image("full", MAX_ATTACHMENT_INLINE_BYTES)], &[text("more", "context")], true)
            .is_empty()
    );
}

/// A PDF counts by its size and needs no model that sees (`attachmentInlineBytes`,
/// renderer/lib/composer-attachment-operation.ts:50 of v0.75.0).
#[test]
fn pdfs_count_by_size_and_join_a_text_only_model() {
    let pdf = |id: &str| Attachment { kind: AttachmentKind::Document, ..image(id, EIGHT_MB) };
    let accepted = accept_composer_attachments(&[], &[pdf("one"), pdf("two"), pdf("three")], false);
    assert_eq!(ids(&accepted), ["one", "two"]);
    assert!(accept_composer_attachments(&accepted, &[text("more", "context")], false).is_empty());
}

/// ts: commit uses latest model support and deduplicates retained identities
#[test]
fn commit_uses_latest_model_support_and_deduplicates_retained_identities() {
    let existing = text("existing", "context");
    let added = vec![image("image", EIGHT_MB), existing.clone(), text("new", "context"), text("new", "context")];
    assert_eq!(accept_composer_attachments(&[existing], &added, false), vec![text("new", "context")]);
    assert_eq!(accept_composer_attachments(&[], &[image("image", EIGHT_MB)], true), vec![image("image", EIGHT_MB)]);
}

/// ts: capacity uses retained UTF-8 text, including exact byte boundaries
#[test]
fn capacity_uses_retained_utf_8_text_including_exact_byte_boundaries() {
    let current = vec![image("current", MAX_ATTACHMENT_INLINE_BYTES - 4)];
    let mut unicode = text("unicode", "😀");
    unicode.size = 999_999_999.0;
    assert_eq!(
        accept_composer_attachments(&current, &[unicode.clone(), text("extra", "context")], true),
        vec![unicode]
    );
    assert_eq!(
        accept_composer_attachments(&current, &[text("too-large", "😀a"), text("fits", "é")], true),
        vec![text("fits", "é")]
    );
}

/// ts: unmount invalidates pending success, error, and deferred focus callbacks
#[test]
fn unmount_invalidates_pending_success_error_and_deferred_focus_callbacks() {
    let mut operation = AttachmentOperation::default();
    let token = operation.begin().expect("token");
    let mut effects = Vec::new();
    operation.cancel();
    for effect in ["append", "toast", "focus"] {
        if operation.is_current(token) {
            effects.push(effect);
        }
    }
    operation.finish(token);
    assert!(effects.is_empty());
    assert!(!operation.is_busy());
}

/// ts: cancelled clipboard preparation cannot proceed to IPC after remount
#[test]
fn cancelled_clipboard_preparation_cannot_proceed_to_ipc_after_remount() {
    let mut operation = AttachmentOperation::default();
    let old = operation.begin().expect("old");
    operation.cancel();
    let replacement = operation.begin().expect("replacement");
    assert!(!operation.is_current(old));
    operation.finish(old);
    assert!(operation.is_busy());
    assert_eq!(operation.begin(), None);
    assert!(operation.is_current(replacement));
    operation.finish(replacement);
    assert!(!operation.is_busy());
}

/// ts: a newer read invalidates focus scheduled by a completed read
#[test]
fn a_newer_read_invalidates_focus_scheduled_by_a_completed_read() {
    let mut operation = AttachmentOperation::default();
    let first = operation.begin().expect("first");
    assert_eq!(operation.begin(), None);
    operation.finish(first);
    assert!(operation.is_current(first));
    let second = operation.begin().expect("second");
    assert!(!operation.is_current(first));
    assert!(operation.is_current(second));
}

/// ts: non-vision commit accepts staged image path text attachments while still dropping inline images
#[test]
fn a_text_only_model_takes_a_pictures_path_and_not_the_picture() {
    let staged = text("staged-1", "Image file path: /tmp/aiden-clipboard-images/pasted.png");
    assert_eq!(accept_composer_attachments(&[], &[image("inline-1", 4), staged.clone()], false), [staged]);
}
