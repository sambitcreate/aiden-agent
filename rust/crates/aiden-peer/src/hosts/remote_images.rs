//! 1:1 Rust port of `renderer/lib/hosts/remote-images.ts`.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::{Arc, Mutex};

use aiden_protocol::{Attachment, AttachmentKind, ChatMessage};
use aiden_shared::attachment_contract::MAX_INLINE_IMAGE_BYTES;
use base64::Engine as _;
use tokio::sync::Semaphore;

use crate::hosts::host_chat_adapter::{HostChatError, HostChatResult, PeerAttachmentContent};

/// Concurrency cap for remote image reads per host (`REMOTE_IMAGE_READS_PER_HOST`).
pub const REMOTE_IMAGE_READS_PER_HOST: usize = 3;

/// Expected image metadata from the transcript listing.
#[derive(Debug, Clone, PartialEq)]
pub struct ExpectedRemoteImage {
    pub id: String,
    pub mime_type: String,
    pub size: f64,
}

/// Validates wire image payload (`peerAttachmentContent`).
pub fn peer_attachment_content(mime_type: &str, bytes: Vec<u8>) -> Result<PeerAttachmentContent, String> {
    if mime_type != "image/png" && mime_type != "image/jpeg" {
        return Err("The other computer sent an image Aiden cannot read.".to_owned());
    }
    Ok(PeerAttachmentContent { mime_type: mime_type.to_owned(), bytes })
}

/// `remoteImageReadable`.
pub fn remote_image_readable(mime_type: &str, size: f64) -> bool {
    (mime_type == "image/png" || mime_type == "image/jpeg")
        && size.is_finite()
        && size.fract() == 0.0
        && size > 0.0
        && size <= MAX_INLINE_IMAGE_BYTES as f64
}

/// `acceptRemoteImage`: returns base64 when bytes match the listed mime type and size.
pub fn accept_remote_image(expected_mime: &str, expected_size: f64, content: &PeerAttachmentContent) -> Option<String> {
    if content.mime_type != expected_mime || (content.bytes.len() as f64) != expected_size {
        return None;
    }
    Some(base64::engine::general_purpose::STANDARD.encode(&content.bytes))
}

fn needs_bytes(attachment: &Attachment) -> bool {
    attachment.kind == AttachmentKind::Image
        && attachment.data.as_deref().is_none_or(str::is_empty)
        && remote_image_readable(&attachment.mime_type, attachment.size)
}

/// `withRemoteImageData`: fills in loaded base64 image data into a remote transcript.
pub fn with_remote_image_data(messages: &[ChatMessage], loaded: &BTreeMap<String, String>) -> Vec<ChatMessage> {
    if loaded.is_empty() {
        return messages.to_vec();
    }
    messages
        .iter()
        .map(|message| {
            let Some(atts) = &message.attachments else {
                return message.clone();
            };
            let any = atts.iter().any(|a| needs_bytes(a) && loaded.contains_key(&a.id));
            if !any {
                return message.clone();
            }
            let mut copy = message.clone();
            copy.attachments = Some(
                atts.iter()
                    .map(|att| {
                        if needs_bytes(att)
                            && let Some(data) = loaded.get(&att.id)
                        {
                            let mut next = att.clone();
                            next.data = Some(data.clone());
                            return next;
                        }
                        att.clone()
                    })
                    .collect(),
            );
            copy
        })
        .collect()
}

/// Extracts all readable image attachments missing their bytes from a transcript.
pub fn wanted_remote_images(messages: &[ChatMessage]) -> Vec<ExpectedRemoteImage> {
    let mut out = Vec::new();
    for message in messages {
        if let Some(atts) = &message.attachments {
            for att in atts {
                if needs_bytes(att) {
                    out.push(ExpectedRemoteImage {
                        id: att.id.clone(),
                        mime_type: att.mime_type.clone(),
                        size: att.size,
                    });
                }
            }
        }
    }
    out
}

/// Whether a read error means the image is permanently gone (never retry).
pub fn is_remote_image_gone(error: &HostChatError) -> bool {
    if error.retryable == Some(true) {
        return false;
    }
    if [Some(error.code.as_str()), error.remote_code.as_deref()]
        .into_iter()
        .flatten()
        .any(|c| matches!(c, "not_found" | "unsupported" | "capability_denied"))
    {
        return true;
    }
    error.status.is_some_and(|s| (400..500).contains(&s) && s != 408 && s != 429)
}

/// Per-host concurrency limiter and cache for remote image reads (`REMOTE_IMAGE_READS_PER_HOST`).
#[derive(Default)]
pub struct RemoteImageLoader {
    semaphores: Mutex<BTreeMap<String, Arc<Semaphore>>>,
    loaded: Mutex<BTreeMap<String, String>>,
    gone: Mutex<BTreeSet<String>>,
}

impl RemoteImageLoader {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn loaded_map(&self) -> BTreeMap<String, String> {
        self.loaded.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    pub fn gone_set(&self) -> BTreeSet<String> {
        self.gone.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    fn host_semaphore(&self, host_id: &str) -> Arc<Semaphore> {
        let mut map = self.semaphores.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        map.entry(host_id.to_owned()).or_insert_with(|| Arc::new(Semaphore::new(REMOTE_IMAGE_READS_PER_HOST))).clone()
    }

    /// Reads one image under the host's concurrency cap with up to 2 retries for transient errors.
    pub async fn load_one<F, Fut>(
        &self,
        host_id: &str,
        expected: &ExpectedRemoteImage,
        mut read: F,
    ) -> Result<String, HostChatError>
    where
        F: FnMut(String) -> Fut,
        Fut: Future<Output = HostChatResult<PeerAttachmentContent>>,
    {
        if let Some(cached) =
            self.loaded.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(&expected.id).cloned()
        {
            return Ok(cached);
        }
        if self.gone.lock().unwrap_or_else(std::sync::PoisonError::into_inner).contains(&expected.id) {
            return Err(HostChatError {
                code: "not_found".to_owned(),
                message: "Image is no longer available.".to_owned(),
                status: Some(404),
                remote_code: Some("not_found".to_owned()),
                retryable: Some(false),
            });
        }
        let sem = self.host_semaphore(host_id);
        let mut failures = 0usize;
        loop {
            let Ok(_permit) = sem.acquire().await else {
                return Err(HostChatError {
                    code: "cancelled".to_owned(),
                    message: "Image loader closed.".to_owned(),
                    status: None,
                    remote_code: None,
                    retryable: Some(false),
                });
            };
            match read(expected.id.clone()).await {
                Ok(content) => {
                    if let Some(data) = accept_remote_image(&expected.mime_type, expected.size, &content) {
                        self.loaded
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .insert(expected.id.clone(), data.clone());
                        return Ok(data);
                    }
                    self.gone.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(expected.id.clone());
                    return Err(HostChatError {
                        code: "invalid_response".to_owned(),
                        message: "The other computer sent a different image.".to_owned(),
                        status: None,
                        remote_code: None,
                        retryable: Some(false),
                    });
                }
                Err(err) => {
                    if is_remote_image_gone(&err) {
                        self.gone.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(expected.id.clone());
                        return Err(err);
                    }
                    failures += 1;
                    if failures >= 3 {
                        return Err(err);
                    }
                }
            }
        }
    }
}
