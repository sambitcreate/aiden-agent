//! 1:1 Rust port of `renderer/lib/hosts/remote-attachments.ts`.

use std::fmt;

use aiden_protocol::{Attachment, AttachmentKind};
use aiden_shared::attachment_contract::{
    InlineAttachment, MAX_ATTACHMENT_INLINE_BYTES, MAX_INLINE_IMAGE_BYTES, is_canonical_raster_image_mime_type,
};
use base64::Engine as _;

use crate::hosts::host_chat_adapter::HostChatAttachmentUpload;

/// The host stages at most this many uploads for one turn.
pub const MAX_REMOTE_ATTACHMENTS_PER_TURN: usize = 10;
const MAX_REMOTE_TEXT_CHARACTERS: usize = 100_000;
const MAX_REMOTE_NAME_CHARACTERS: usize = 255;

const REMOTE_IMAGE_SCALES: [f64; 5] = [1.0, 0.75, 0.5, 0.35, 0.25];

const TOO_LARGE_TOGETHER: &str =
    "These attachments are too large to send to another computer together. Send fewer at a time.";

fn is_remote_text_mime(mime: &str) -> bool {
    matches!(
        mime,
        "text/plain"
            | "text/markdown"
            | "text/csv"
            | "application/json"
            | "application/xml"
            | "application/yaml"
            | "application/x-yaml"
            | "application/javascript"
            | "application/typescript"
    )
}

/// `RemoteAttachmentError`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteAttachmentError(pub String);

impl fmt::Display for RemoteAttachmentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for RemoteAttachmentError {}

fn remote_name(name: &str) -> String {
    let cleaned: String = name
        .trim()
        .chars()
        .map(|c| if c == '/' || c == '\\' || c.is_control() { '_' } else { c })
        .take(MAX_REMOTE_NAME_CHARACTERS)
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() { "attachment".to_owned() } else { trimmed.to_owned() }
}

/// `remoteAttachmentUploads`.
pub fn remote_attachment_uploads(
    attachments: &[Attachment],
) -> Result<Vec<HostChatAttachmentUpload>, RemoteAttachmentError> {
    if attachments.len() > MAX_REMOTE_ATTACHMENTS_PER_TURN {
        return Err(RemoteAttachmentError(format!(
            "Another computer takes up to {MAX_REMOTE_ATTACHMENTS_PER_TURN} attachments per message."
        )));
    }
    let mut uploads = Vec::with_capacity(attachments.len());
    for attachment in attachments {
        let raw_name = attachment.name.to_string();
        let name = remote_name(&raw_name);
        if attachment.kind == AttachmentKind::Image {
            let mime = attachment.mime_type.to_lowercase();
            if mime != "image/png" && mime != "image/jpeg" {
                return Err(RemoteAttachmentError(format!(
                    "{raw_name} can't be sent to another computer. Use a PNG or JPEG image."
                )));
            }
            let Some(data) = attachment.data.as_ref().filter(|d| !d.is_empty()) else {
                return Err(RemoteAttachmentError(format!("{raw_name} could not be read.")));
            };
            if attachment.size > MAX_INLINE_IMAGE_BYTES as f64 {
                return Err(RemoteAttachmentError(format!("{raw_name} is too large to send to another computer.")));
            }
            uploads.push(HostChatAttachmentUpload::Image { name, mime_type: mime, data: data.clone() });
        } else if attachment.kind == AttachmentKind::Document {
            return Err(RemoteAttachmentError(format!(
                "{raw_name} can't be sent to another computer. It takes photos and text files."
            )));
        } else {
            let Some(text) = &attachment.text else {
                return Err(RemoteAttachmentError(format!("{raw_name} could not be read.")));
            };
            let mime = attachment.mime_type.to_lowercase();
            let truncated: String = text.as_str().chars().take(MAX_REMOTE_TEXT_CHARACTERS).collect();
            uploads.push(HostChatAttachmentUpload::Text {
                name,
                mime_type: if is_remote_text_mime(&mime) { mime } else { "text/plain".to_owned() },
                text: truncated,
            });
        }
    }
    Ok(uploads)
}

/// Decoded image handle used by `prepare_remote_attachment_uploads`.
pub trait DecodedImage: Send {
    fn width(&self) -> u32;
    fn height(&self) -> u32;
    fn encode(&mut self, width: u32, height: u32, mime_type: &str) -> Option<Vec<u8>>;
}

fn renamed(name: &str, mime_type: &str) -> String {
    let ext = if mime_type == "image/png" { ".png" } else { ".jpg" };
    let stem = match name.rsplit_once('.') {
        Some((s, e)) if !e.is_empty() && e.len() <= 8 && e.bytes().all(|b| b.is_ascii_alphanumeric()) => s,
        _ => name,
    };
    let stem = if stem.is_empty() { "image" } else { stem };
    format!("{stem}{ext}")
}

fn inline_bytes(attachment: &Attachment) -> usize {
    InlineAttachment::from(attachment).bytes().max(0.0) as usize
}

/// `prepareRemoteAttachmentUploads` with an injectable decoder.
pub fn prepare_remote_attachment_uploads<D>(
    attachments: &[Attachment],
    mut decode: D,
) -> Result<Vec<HostChatAttachmentUpload>, RemoteAttachmentError>
where
    D: FnMut(&[u8], &str) -> Option<Box<dyn DecodedImage>>,
{
    if attachments.len() > MAX_REMOTE_ATTACHMENTS_PER_TURN {
        return remote_attachment_uploads(attachments);
    }
    let mut ready: Vec<Attachment> = attachments.to_vec();
    for index in 0..ready.len() {
        if ready[index].kind != AttachmentKind::Image {
            continue;
        }
        let mime = ready[index].mime_type.to_lowercase();
        let fits = ready[index].size <= MAX_INLINE_IMAGE_BYTES as f64;
        if (mime == "image/png" || mime == "image/jpeg") && fits {
            continue;
        }
        let Some(data) = ready[index].data.as_ref().filter(|d| !d.is_empty()) else {
            continue;
        };
        if !is_canonical_raster_image_mime_type(&mime) {
            continue;
        }
        let raw_name = ready[index].name.to_string();
        if mime == "image/heic" || mime == "image/heif" {
            return Err(RemoteAttachmentError(format!(
                "{raw_name} is a HEIC photo, which can't be sent to another computer yet. Export it as a JPEG and attach it again."
            )));
        }
        let others: usize = ready.iter().enumerate().filter(|(i, _)| *i != index).map(|(_, a)| inline_bytes(a)).sum();
        let limit = (MAX_ATTACHMENT_INLINE_BYTES as usize).saturating_sub(others).min(MAX_INLINE_IMAGE_BYTES as usize);
        if limit == 0 {
            return Err(RemoteAttachmentError(TOO_LARGE_TOGETHER.to_owned()));
        }
        let bytes = base64::engine::general_purpose::STANDARD.decode(data).ok();
        let Some(mut image) = bytes.as_deref().and_then(|b| decode(b, &mime)) else {
            return Err(RemoteAttachmentError(format!(
                "{raw_name} can't be sent to another computer. Save it as a PNG or JPEG and attach it again."
            )));
        };
        let targets: &[&str] = if mime == "image/jpeg" { &["image/jpeg"] } else { &["image/png", "image/jpeg"] };
        let mut encoded_ok = None;
        'outer: for scale in REMOTE_IMAGE_SCALES {
            for &target in targets {
                let w = ((image.width() as f64) * scale).round().max(1.0) as u32;
                let h = ((image.height() as f64) * scale).round().max(1.0) as u32;
                if let Some(out) = image.encode(w, h, target)
                    && !out.is_empty()
                    && out.len() <= limit
                {
                    encoded_ok = Some((target, out));
                    break 'outer;
                }
            }
        }
        let Some((target, out_bytes)) = encoded_ok else {
            return Err(RemoteAttachmentError(format!("{raw_name} is too large to send to another computer.")));
        };
        let mut updated = ready[index].clone();
        updated.name = renamed(&raw_name, target).into();
        updated.mime_type = target.to_owned();
        updated.size = out_bytes.len() as f64;
        updated.data = Some(base64::engine::general_purpose::STANDARD.encode(&out_bytes));
        ready[index] = updated;
    }
    let total: usize = ready.iter().map(inline_bytes).sum();
    if total > MAX_ATTACHMENT_INLINE_BYTES as usize {
        return Err(RemoteAttachmentError(TOO_LARGE_TOGETHER.to_owned()));
    }
    remote_attachment_uploads(&ready)
}
