//! Telegram inbound media normalization for Aiden chat attachments.
//! Port of `main/services/telegram/telegram-inbound.ts`.

use std::sync::Arc;

use aiden_shared::attachment_contract::{MAX_INLINE_IMAGE_BYTES, is_canonical_raster_image_mime_type};
use aiden_shared::js::trim;
use aiden_voice::budget::{VoiceProviderResolution, voice_setup_message};
use async_trait::async_trait;
use base64::Engine;
use tokio_util::sync::CancellationToken;

use crate::bot_api::{TelegramFile, TelegramMessage};
use crate::markdown::slice_utf16_prefix;
use crate::queue::TelegramAttachment;

/// Maximum Telegram Bot API download size (20 MiB).
pub const MAX_TELEGRAM_DOWNLOAD_BYTES: usize = 20 * 1024 * 1024;
/// Maximum Aiden raster image attachment size (8 MiB).
pub const MAX_IMAGE_BYTES: usize = MAX_INLINE_IMAGE_BYTES as usize;
/// Maximum text attachment characters before truncation.
pub const MAX_TEXT_CHARS: usize = 100_000;

const TEXT_MIME_PREFIXES: &[&str] = &["text/", "application/json", "application/xml", "application/javascript"];

/// Stored local file metadata in Aiden's private Telegram inbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelegramInboundLocalFile {
    pub name: String,
    pub mime_type: String,
    pub path: String,
    pub size: usize,
}

/// Normalized inbound Telegram content ready for an Aiden chat turn.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TelegramInboundContent {
    pub text: String,
    pub attachments: Vec<TelegramAttachment>,
    pub notices: Vec<String>,
    pub local_files: Vec<TelegramInboundLocalFile>,
    pub has_voice_input: bool,
}

/// Audio transcription input.
#[derive(Debug, Clone)]
pub struct TranscribeAudioInput {
    pub audio_base64: String,
    pub mime_type: String,
}

/// File storage input.
#[derive(Debug, Clone)]
pub struct StoreInboundFileInput {
    pub bytes: Vec<u8>,
    pub name: String,
    pub mime_type: String,
}

/// Inbound normalization dependencies.
#[async_trait]
pub trait TelegramInboundDeps: Send + Sync {
    async fn download_file(&self, file_id: &str) -> Result<(TelegramFile, Vec<u8>), String>;

    async fn transcribe_audio(&self, _input: TranscribeAudioInput) -> Option<Result<String, String>> {
        None
    }

    async fn store_file(&self, _input: StoreInboundFileInput) -> Option<Result<String, String>> {
        None
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CandidateKind {
    Image,
    Text,
    Voice,
    File,
}

struct FileCandidate {
    file_id: String,
    name: String,
    mime_type: String,
    declared_size: Option<u64>,
    kind: CandidateKind,
}

fn collect_candidates(message: &TelegramMessage) -> Vec<FileCandidate> {
    let mut result = Vec::new();
    if let Some(photo) = message.photo.as_ref().and_then(|p| p.last()) {
        result.push(FileCandidate {
            file_id: photo.file_id.clone(),
            name: format!("telegram-photo-{}.jpg", message.message_id),
            mime_type: "image/jpeg".to_owned(),
            declared_size: photo.file_size,
            kind: CandidateKind::Image,
        });
    }
    if let Some(doc) = &message.document {
        let mime_type = doc.mime_type.clone().unwrap_or_else(|| "application/octet-stream".to_owned());
        let kind = if is_canonical_raster_image_mime_type(&mime_type) {
            CandidateKind::Image
        } else if TEXT_MIME_PREFIXES.iter().any(|p| mime_type.starts_with(p)) {
            CandidateKind::Text
        } else {
            CandidateKind::File
        };
        result.push(FileCandidate {
            file_id: doc.file_id.clone(),
            name: doc.file_name.clone().unwrap_or_else(|| format!("telegram-document-{}", message.message_id)),
            mime_type,
            declared_size: doc.file_size,
            kind,
        });
    }
    if let Some(voice) = &message.voice {
        result.push(FileCandidate {
            file_id: voice.file_id.clone(),
            name: message
                .audio
                .as_ref()
                .and_then(|a| a.file_name.clone())
                .unwrap_or_else(|| format!("telegram-voice-{}.ogg", message.message_id)),
            mime_type: voice.mime_type.clone().unwrap_or_else(|| "audio/ogg".to_owned()),
            declared_size: voice.file_size,
            kind: CandidateKind::Voice,
        });
    } else if let Some(audio) = &message.audio {
        result.push(FileCandidate {
            file_id: audio.file_id.clone(),
            name: audio.file_name.clone().unwrap_or_else(|| format!("telegram-voice-{}.ogg", message.message_id)),
            mime_type: audio.mime_type.clone().unwrap_or_else(|| "audio/ogg".to_owned()),
            declared_size: audio.file_size,
            kind: CandidateKind::Voice,
        });
    }
    if let Some(video) = &message.video {
        result.push(FileCandidate {
            file_id: video.file_id.clone(),
            name: video.file_name.clone().unwrap_or_else(|| format!("telegram-video-{}.mp4", message.message_id)),
            mime_type: video.mime_type.clone().unwrap_or_else(|| "video/mp4".to_owned()),
            declared_size: video.file_size,
            kind: CandidateKind::File,
        });
    }
    if let Some(anim) = &message.animation {
        result.push(FileCandidate {
            file_id: anim.file_id.clone(),
            name: anim.file_name.clone().unwrap_or_else(|| format!("telegram-animation-{}", message.message_id)),
            mime_type: anim.mime_type.clone().unwrap_or_else(|| "application/octet-stream".to_owned()),
            declared_size: anim.file_size,
            kind: CandidateKind::File,
        });
    }
    result
}

/// Normalize an inbound Telegram message (text, media, voice, reply, forward) for Aiden.
pub async fn normalize_telegram_inbound(
    deps: &dyn TelegramInboundDeps,
    message: &TelegramMessage,
) -> TelegramInboundContent {
    let mut text = message.text.clone().or_else(|| message.caption.clone()).unwrap_or_default();
    let mut attachments = Vec::new();
    let mut notices = Vec::new();
    let mut local_files = Vec::new();
    let mut has_voice_input = false;

    for candidate in collect_candidates(message) {
        if candidate.declared_size.is_some_and(|s| s > MAX_TELEGRAM_DOWNLOAD_BYTES as u64) {
            notices.push(format!(
                "{} was skipped because it exceeds Telegram's 20 MB bot download limit.",
                candidate.name
            ));
            continue;
        }
        let bytes = match deps.download_file(&candidate.file_id).await {
            Ok((_, bytes)) => bytes,
            Err(cause) => {
                notices.push(format!("{} could not be downloaded: {cause}", candidate.name));
                continue;
            }
        };
        if bytes.len() > MAX_TELEGRAM_DOWNLOAD_BYTES {
            notices.push(format!("{} was skipped because it is too large.", candidate.name));
            continue;
        }

        match candidate.kind {
            CandidateKind::Voice => {
                has_voice_input = true;
                let audio_base64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
                match deps
                    .transcribe_audio(TranscribeAudioInput { audio_base64, mime_type: candidate.mime_type.clone() })
                    .await
                {
                    None => {
                        notices.push(format!(
                            "Voice file {} arrived, but Aiden voice transcription is unavailable.",
                            candidate.name
                        ));
                    }
                    Some(Err(cause)) => {
                        notices.push(format!("{} was not transcribed: {cause}", candidate.name));
                    }
                    Some(Ok(transcript)) => {
                        let trimmed = trim(&transcript);
                        if !trimmed.is_empty() {
                            if text.is_empty() {
                                text = format!("[Voice transcript]\n{trimmed}");
                            } else {
                                text = format!("{text}\n\n[Voice transcript]\n{trimmed}");
                            }
                        }
                    }
                }
            }
            CandidateKind::Image => {
                if bytes.len() > MAX_IMAGE_BYTES {
                    notices.push(format!("{} was skipped because Aiden images are limited to 8 MB.", candidate.name));
                    continue;
                }
                attachments.push(TelegramAttachment {
                    id: format!("telegram-{}-{}", message.message_id, candidate.file_id),
                    name: candidate.name,
                    mime_type: candidate.mime_type,
                    kind: "image".to_owned(),
                    size: bytes.len(),
                    data: Some(base64::engine::general_purpose::STANDARD.encode(&bytes)),
                    text: None,
                });
            }
            CandidateKind::Text => {
                let decoded = String::from_utf8_lossy(&bytes).into_owned();
                let bounded = if decoded.encode_utf16().count() > MAX_TEXT_CHARS {
                    format!("{}\n… [truncated]", slice_utf16_prefix(&decoded, MAX_TEXT_CHARS))
                } else {
                    decoded
                };
                attachments.push(TelegramAttachment {
                    id: format!("telegram-{}-{}", message.message_id, candidate.file_id),
                    name: candidate.name.clone(),
                    mime_type: candidate.mime_type.clone(),
                    kind: "text".to_owned(),
                    size: bytes.len(),
                    data: None,
                    text: Some(bounded),
                });
                let size = bytes.len();
                match deps
                    .store_file(StoreInboundFileInput {
                        bytes,
                        name: candidate.name.clone(),
                        mime_type: candidate.mime_type.clone(),
                    })
                    .await
                {
                    Some(Ok(stored_path)) => {
                        local_files.push(TelegramInboundLocalFile {
                            name: candidate.name,
                            mime_type: candidate.mime_type,
                            path: stored_path,
                            size,
                        });
                    }
                    Some(Err(cause)) => {
                        notices.push(format!("{} could not be downloaded: {cause}", candidate.name));
                    }
                    None => {}
                }
            }
            CandidateKind::File => {
                let size = bytes.len();
                match deps
                    .store_file(StoreInboundFileInput {
                        bytes,
                        name: candidate.name.clone(),
                        mime_type: candidate.mime_type.clone(),
                    })
                    .await
                {
                    None => {
                        notices.push(format!(
                            "{} ({}) arrived, but Aiden's Telegram inbox is unavailable.",
                            candidate.name, candidate.mime_type
                        ));
                    }
                    Some(Ok(stored_path)) => {
                        local_files.push(TelegramInboundLocalFile {
                            name: candidate.name,
                            mime_type: candidate.mime_type,
                            path: stored_path,
                            size,
                        });
                    }
                    Some(Err(cause)) => {
                        notices.push(format!("{} could not be downloaded: {cause}", candidate.name));
                    }
                }
            }
        }
    }

    if let Some(replied_msg) = &message.reply_to_message
        && let Some(replied) =
            replied_msg.text.as_deref().or(replied_msg.caption.as_deref()).map(trim).filter(|s| !s.is_empty())
    {
        text = trim(&format!("[Replying to]\n{replied}\n\n{text}")).to_owned();
    }
    if message.forward_origin.is_some() {
        text = trim(&format!("[Forwarded Telegram message]\n{text}")).to_owned();
    }
    if !local_files.is_empty() {
        let inventory = local_files
            .iter()
            .map(|f| format!("File: {}\nType: {}\nSize: {} bytes\nLocal path: {}", f.name, f.mime_type, f.size, f.path))
            .collect::<Vec<_>>()
            .join("\n\n");
        let mut parts = Vec::new();
        if !text.is_empty() {
            parts.push(text);
        }
        parts.push("[Aiden Telegram inbox: private local copies available for inspection]".to_owned());
        parts.push(inventory);
        text = parts.join("\n\n");
    }

    TelegramInboundContent { text, attachments, notices, local_files, has_voice_input }
}

/// Audio on its way to the resolved voice provider.
#[derive(Debug, Clone)]
pub struct TranscribeInput {
    pub audio_base64: String,
    pub mime_type: String,
    pub model: Option<String>,
    pub cancel: Option<CancellationToken>,
}

/// The voice providers [`TranscribeRouter`] chooses between (`TranscribeRouterDeps`).
#[async_trait]
pub trait TranscribeRouterDeps: Send + Sync {
    async fn resolve(&self) -> Result<VoiceProviderResolution, String>;
    async fn local_ogg_opus(
        &self,
        bytes: Vec<u8>,
        model_id: &str,
        cancel: Option<CancellationToken>,
    ) -> Result<String, String>;
    async fn openai(&self, input: TranscribeInput) -> Result<String, String>;
    async fn gemini(&self, input: TranscribeInput) -> Result<String, String>;
}

/// Routes encoded audio (Telegram voice notes) through the resolved provider
/// (`createTranscribeRouter` in `main/services/transcription-core.ts`).
pub struct TranscribeRouter {
    deps: Arc<dyn TranscribeRouterDeps>,
}

impl TranscribeRouter {
    pub fn new(deps: Arc<dyn TranscribeRouterDeps>) -> Self {
        Self { deps }
    }

    pub async fn transcribe(&self, input: TranscribeInput) -> Result<String, String> {
        match self.deps.resolve().await? {
            VoiceProviderResolution::NeedsSetup { reason } => Err(voice_setup_message(reason).to_owned()),
            VoiceProviderResolution::ReadyLocal { model_id, .. } => {
                if !is_ogg_opus(&input.mime_type) {
                    return Err("This audio format needs a cloud voice provider.".to_owned());
                }
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(input.audio_base64.as_bytes())
                    .map_err(|_| "The audio could not be read.".to_owned())?;
                self.deps.local_ogg_opus(bytes, &model_id, input.cancel).await
            }
            VoiceProviderResolution::ReadyCloud { provider: "gemini", .. } => self.deps.gemini(input).await,
            VoiceProviderResolution::ReadyCloud { .. } => self.deps.openai(input).await,
        }
    }
}

/// Ogg/Opus is the only container the on-device path decodes (Telegram voice notes).
fn is_ogg_opus(mime_type: &str) -> bool {
    let mime_type = mime_type.to_ascii_lowercase();
    ["audio/ogg", "audio/opus"].iter().any(|kind| {
        mime_type
            .strip_prefix(kind)
            .is_some_and(|rest| !rest.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_'))
    })
}
