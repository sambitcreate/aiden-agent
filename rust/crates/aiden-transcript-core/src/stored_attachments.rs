//! `renderer/lib/stored-attachments.ts` and the image source rule of
//! `renderer/components/message-attachments.tsx`: stored chat images reach the window as private
//! links without their bytes; reusing one in a new message needs the bytes again.

use aiden_protocol::{Attachment, AttachmentKind};
use aiden_shared::attachment_contract::is_canonical_raster_image_mime_type;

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

/// The pixel size recorded when the image was stored (`attachmentPixelSize` without inline
/// bytes; for inline bytes the view reads the header through the image decoder).
pub fn recorded_pixel_size(attachment: &Attachment) -> Option<(f64, f64)> {
    match (attachment.width, attachment.height) {
        (Some(w), Some(h)) if w != 0.0 && h != 0.0 && !w.is_nan() && !h.is_nan() => Some((w, h)),
        _ => None,
    }
}

/// `attachmentsWithBytes`: every image with its bytes filled in, ready for the composer, in the
/// exact shape a renderer append sends (`id`, `name`, `mimeType`, `kind`, `size`, `data`). An
/// image whose bytes can no longer be read is left out, and so is a PDF. `load(chat_id, attachment_id)` returns
/// the base64 bytes.
pub fn attachments_with_bytes<E>(
    chat_id: &str,
    attachments: &[Attachment],
    mut load: impl FnMut(&str, &str) -> Result<String, E>,
) -> Vec<Attachment> {
    attachments
        .iter()
        .filter_map(|attachment| {
            match attachment.kind {
                AttachmentKind::Text => return Some(attachment.clone()),
                // This app cannot attach a PDF to a new message yet, and the composer would refuse
                // the whole prompt; it stays with the message it came with.
                AttachmentKind::Document => return None,
                AttachmentKind::Image => {}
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
