//! `renderer/shared/attachment-contract.ts`: attachment count and size limits.

/// `MAX_ATTACHMENTS_PER_MESSAGE`.
pub const MAX_ATTACHMENTS_PER_MESSAGE: usize = 20;
/// `MAX_ATTACHMENT_INLINE_BYTES`.
pub const MAX_ATTACHMENT_INLINE_BYTES: u64 = 16 * 1024 * 1024;
/// `MAX_INLINE_IMAGE_BYTES`.
pub const MAX_INLINE_IMAGE_BYTES: u64 = 8 * 1024 * 1024;
/// `MAX_INLINE_PDF_BYTES`.
pub const MAX_INLINE_PDF_BYTES: u64 = 8 * 1024 * 1024;

/// `CANONICAL_RASTER_IMAGE_MIME_TYPES`.
pub const CANONICAL_RASTER_IMAGE_MIME_TYPES: [&str; 7] =
    ["image/png", "image/jpeg", "image/gif", "image/webp", "image/bmp", "image/heic", "image/heif"];

/// `isCanonicalRasterImageMimeType`.
pub fn is_canonical_raster_image_mime_type(value: &str) -> bool {
    CANONICAL_RASTER_IMAGE_MIME_TYPES.contains(&value)
}

/// `isCanonicalDocumentMimeType`.
pub fn is_canonical_document_mime_type(value: &str) -> bool {
    value == "application/pdf"
}

/// `attachmentSlotsRemaining`. A count that is not a safe integer (NaN) leaves no slots.
pub fn attachment_slots_remaining(current_count: f64) -> usize {
    let current = if crate::js::is_safe_integer(current_count) {
        current_count.max(0.0)
    } else {
        MAX_ATTACHMENTS_PER_MESSAGE as f64
    };
    (MAX_ATTACHMENTS_PER_MESSAGE as f64 - current).max(0.0) as usize
}

/// What [`attachment_inline_bytes_remaining`] reads of an attachment.
#[derive(Debug, Clone, PartialEq)]
pub enum InlineAttachment<'a> {
    /// An image or a PDF counts its stored size.
    Image {
        /// Bytes.
        size: f64,
    },
    /// A text file counts the UTF-8 bytes of its inlined text.
    Text {
        /// Inlined text.
        text: Option<&'a str>,
    },
}

/// `attachmentInlineBytesRemaining`.
pub fn attachment_inline_bytes_remaining(attachments: &[InlineAttachment<'_>]) -> u64 {
    let mut used: f64 = 0.0;
    for attachment in attachments {
        let bytes = match attachment {
            InlineAttachment::Image { size } => *size,
            InlineAttachment::Text { text } => text.unwrap_or("").len() as f64,
        };
        if !crate::js::is_safe_integer(bytes) || bytes < 0.0 {
            return 0;
        }
        used += bytes;
        if used >= MAX_ATTACHMENT_INLINE_BYTES as f64 {
            return 0;
        }
    }
    MAX_ATTACHMENT_INLINE_BYTES - used as u64
}

/// `textAttachmentBody`: text attachments appended to a Bot message body.
pub fn text_attachment_body(attachments: &[aiden_protocol::Attachment]) -> String {
    attachments
        .iter()
        .filter(|a| a.kind == aiden_protocol::AttachmentKind::Text)
        .filter_map(|a| a.text.as_ref().filter(|t| !t.is_empty()).map(|t| format!("\n\n{}:\n{}", a.name, t)))
        .collect()
}
