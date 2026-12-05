//! port-of: renderer/shared/attachment-contract.test.ts

use aiden_shared::attachment_contract::{
    InlineAttachment, MAX_ATTACHMENT_INLINE_BYTES, MAX_ATTACHMENTS_PER_MESSAGE, attachment_inline_bytes_remaining,
    attachment_slots_remaining,
};

/// ts: attachment picker requests respect the cumulative message cap
#[test]
fn attachment_picker_requests_respect_the_cumulative_message_cap() {
    assert_eq!(attachment_slots_remaining(18.0), 2);
    assert_eq!(attachment_slots_remaining(MAX_ATTACHMENTS_PER_MESSAGE as f64), 0);
    assert_eq!(attachment_slots_remaining(MAX_ATTACHMENTS_PER_MESSAGE as f64 + 1.0), 0);
    assert_eq!(attachment_slots_remaining(0.0), MAX_ATTACHMENTS_PER_MESSAGE);
    assert_eq!(attachment_slots_remaining(f64::NAN), 0);
}

/// ts: attachment data capacity survives repeated picker batches
#[test]
fn attachment_data_capacity_survives_repeated_picker_batches() {
    assert_eq!(
        attachment_inline_bytes_remaining(&[
            InlineAttachment::Image { size: 8.0 * 1024.0 * 1024.0 },
            InlineAttachment::Text { text: Some("hello") },
        ]),
        MAX_ATTACHMENT_INLINE_BYTES - 8 * 1024 * 1024 - 5
    );
    assert_eq!(
        attachment_inline_bytes_remaining(&[InlineAttachment::Image { size: MAX_ATTACHMENT_INLINE_BYTES as f64 }]),
        0
    );
}
