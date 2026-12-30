//! `renderer/lib/stored-attachments.ts` and the image source rule of
//! `renderer/components/message-attachments.tsx`: stored chat images reach the window as private
//! links without their bytes; reusing one in a new message needs the bytes again.

use aiden_protocol::{Attachment, AttachmentKind};
use aiden_shared::attachment_contract::{is_canonical_document_mime_type, is_canonical_raster_image_mime_type};

/// The only scheme an attachment image may be drawn from besides its inline bytes.
pub const PRIVATE_ATTACHMENT_SCHEME: &str = "aiden-attachment:";

/// Where an image attachment draws from (`inlineImageSource`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageSource {
    /// Inline base64 bytes: `data:<mime>;base64,<data>`.
    Data(String),
    /// The private `aiden-attachment:` link of an image stored beside the chat.
    Stored(String),
}

impl ImageSource {
    /// The source as the `src` string TS would use.
    pub fn as_src(&self) -> &str {
        match self {
            Self::Data(src) | Self::Stored(src) => src,
        }
    }
}

/// `inlineImageSource`: an image's inline bytes or its private stored link; never any other
/// URL (a remote tracker link is never drawn).
pub fn inline_image_source(attachment: &Attachment) -> Option<ImageSource> {
    if attachment.kind != AttachmentKind::Image || !is_canonical_raster_image_mime_type(&attachment.mime_type) {
        return None;
    }
    if let Some(data) = attachment.data.as_deref().filter(|d| !d.is_empty()) {
        return Some(ImageSource::Data(format!("data:{};base64,{data}", attachment.mime_type)));
    }
    attachment
        .url
        .as_deref()
        .filter(|url| url.starts_with(PRIVATE_ATTACHMENT_SCHEME))
        .map(|url| ImageSource::Stored(url.to_owned()))
}

/// `inlineDocumentSource`: whether a PDF's own bytes are here to open, inline or beside the chat;
/// never any other URL.
pub fn has_document_source(attachment: &Attachment) -> bool {
    attachment.kind == AttachmentKind::Document
        && is_canonical_document_mime_type(&attachment.mime_type)
        && (attachment.sha256.is_some()
            || attachment.data.as_deref().is_some_and(|data| !data.is_empty())
            || attachment.url.as_deref().is_some_and(|url| url.starts_with(PRIVATE_ATTACHMENT_SCHEME)))
}

/// The pixel size recorded when the image was stored (`attachmentPixelSize` without inline
/// bytes; for inline bytes the view reads the header through the image decoder).
pub fn recorded_pixel_size(attachment: &Attachment) -> Option<(f64, f64)> {
    match (attachment.width, attachment.height) {
        (Some(w), Some(h)) if w != 0.0 && h != 0.0 && !w.is_nan() && !h.is_nan() => Some((w, h)),
        _ => None,
    }
}

/// `attachmentsWithBytes`: every image and PDF with its bytes filled in, ready for the composer,
/// in the exact shape a renderer append sends (`id`, `name`, `mimeType`, `kind`, `size`, `data`).
/// One whose bytes can no longer be read is left out. `load(chat_id, attachment_id)` returns the
/// base64 bytes.
pub fn attachments_with_bytes<E>(
    chat_id: &str,
    attachments: &[Attachment],
    mut load: impl FnMut(&str, &str) -> Result<String, E>,
) -> Vec<Attachment> {
    attachments
        .iter()
        .filter_map(|attachment| {
            if attachment.kind == AttachmentKind::Text {
                return Some(attachment.clone());
            }
            let data = match attachment.data.as_deref().filter(|d| !d.is_empty()) {
                Some(data) => data.to_owned(),
                None => load(chat_id, &attachment.id).ok()?,
            };
            Some(Attachment {
                id: attachment.id.clone(),
                name: attachment.name.clone(),
                mime_type: attachment.mime_type.clone(),
                kind: attachment.kind,
                size: attachment.size,
                data: Some(data),
                sha256: None,
                width: None,
                height: None,
                url: None,
                text: None,
                extra: Default::default(),
            })
        })
        .collect()
}
