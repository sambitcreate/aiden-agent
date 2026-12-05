//! `renderer/lib/composer-attach.ts` and `renderer/lib/composer-attachment-operation.ts`.

use aiden_protocol::{Attachment, AttachmentKind};
use aiden_shared::attachment_contract::{
    InlineAttachment, attachment_inline_bytes_remaining, attachment_slots_remaining,
};
use aiden_shared::js::is_safe_integer;

/// Shown when no single composer can take handed-over images.
pub const COMPOSER_IMAGE_UNAVAILABLE: &str =
    "The chat composer is not available. Return to this chat's composer, then try again.";

/// One mounted composer that can receive images from another panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageReceiver {
    /// The chat it belongs to.
    pub chat_id: String,
    /// It is on screen and can take files now.
    pub available: bool,
}

/// `ComposerImageAttachRegistry`: hands images (Screenshot to chat) to exactly one composer.
#[derive(Debug, Clone, Default)]
pub struct ImageAttachRegistry {
    next: u64,
    receivers: Vec<(u64, ImageReceiver)>,
}

impl ImageAttachRegistry {
    /// Register a composer; the token unregisters it.
    pub fn register(&mut self, receiver: ImageReceiver) -> u64 {
        self.next += 1;
        self.receivers.push((self.next, receiver));
        self.next
    }

    /// Unregister.
    pub fn unregister(&mut self, token: u64) {
        self.receivers.retain(|(id, _)| *id != token);
    }

    /// Update a composer's availability.
    pub fn set_available(&mut self, token: u64, available: bool) {
        if let Some((_, receiver)) = self.receivers.iter_mut().find(|(id, _)| *id == token) {
            receiver.available = available;
        }
    }

    /// The token of the single composer that should take `file_count` files, if exactly one can.
    pub fn deliver(&self, chat_id: &str, file_count: usize) -> Option<u64> {
        let mut eligible = self.receivers.iter().filter(|(_, r)| r.chat_id == chat_id && r.available);
        let first = eligible.next()?;
        if eligible.next().is_some() || file_count == 0 {
            return None;
        }
        Some(first.0)
    }
}

/// `ComposerAttachmentOperation`: a completion belongs to one composer and one attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AttachmentOperation {
    generation: u64,
    busy: bool,
}

impl AttachmentOperation {
    /// An attempt is running.
    pub fn is_busy(&self) -> bool {
        self.busy
    }

    /// Start an attempt; `None` while one is running.
    pub fn begin(&mut self) -> Option<u64> {
        if self.busy {
            return None;
        }
        self.busy = true;
        self.generation += 1;
        Some(self.generation)
    }

    /// The token is the latest attempt.
    pub fn is_current(&self, token: u64) -> bool {
        token == self.generation
    }

    /// Finish an attempt (ignored for a stale token).
    pub fn finish(&mut self, token: u64) {
        if self.is_current(token) {
            self.busy = false;
        }
    }

    /// Invalidate every pending completion (unmount).
    pub fn cancel(&mut self) {
        self.generation += 1;
        self.busy = false;
    }
}

fn inline(attachment: &Attachment) -> InlineAttachment<'_> {
    if attachment.kind == AttachmentKind::Image {
        InlineAttachment::Image { size: attachment.size }
    } else {
        InlineAttachment::Text { text: attachment.text.as_ref().map(|t| t.as_str()) }
    }
}

/// `acceptComposerAttachments`: recheck capacity when a read completes.
pub fn accept_composer_attachments(
    current: &[Attachment],
    added: &[Attachment],
    include_images: bool,
) -> Vec<Attachment> {
    let mut remaining_slots = attachment_slots_remaining(current.len() as f64);
    let inline_current: Vec<InlineAttachment<'_>> = current.iter().map(inline).collect();
    let mut remaining_bytes = attachment_inline_bytes_remaining(&inline_current) as f64;
    let mut ids: Vec<&str> = current.iter().map(|a| a.id.as_str()).collect();
    let mut accepted = Vec::new();
    for attachment in added {
        if remaining_slots == 0 {
            break;
        }
        if ids.contains(&attachment.id.as_str()) || (!include_images && attachment.kind == AttachmentKind::Image) {
            continue;
        }
        let bytes = if attachment.kind == AttachmentKind::Image {
            attachment.size
        } else {
            attachment.text.as_ref().map_or(0, |t| t.as_str().len()) as f64
        };
        if !is_safe_integer(bytes) || bytes < 0.0 || bytes > remaining_bytes {
            continue;
        }
        accepted.push(attachment.clone());
        ids.push(&attachment.id);
        remaining_slots -= 1;
        remaining_bytes -= bytes;
    }
    accepted
}
