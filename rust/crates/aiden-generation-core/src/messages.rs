//! `main/services/generation-messages.ts`: shapes Aiden chat messages into Pi messages (as raw
//! JSON, so the runtime crate owns the Pi types) and bounds the text an explicit skill
//! invocation carries.
//!
//! Also ports `visionAttachmentAlias` (`main/services/vision-attachment-reference.ts`) and the
//! visual snapshot id check (`renderer/shared/visual-snapshots.ts`). Grabbed browser elements
//! (a later milestone) arrive through [`GrabbedElementPrompt`].

use std::collections::HashSet;
use std::sync::LazyLock;

use aiden_json::{JsString, Object, Value};
use aiden_protocol::{Attachment, AttachmentKind, ChatMessage, ChatRole};
use aiden_shared::skill_provenance::{SkillInvocationError, SkillInvocationErrorCode};
use regex::Regex;

use crate::js::num;

/// `VISUAL_SNAPSHOT_ID_PREFIX`.
pub const VISUAL_SNAPSHOT_ID_PREFIX: &str = "visual-snapshot_";

static SNAPSHOT_ID: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^visual-snapshot_[0-9a-f]{64}$").ok());

/// The message an over-budget skill invocation fails with.
pub const SKILL_INVOCATION_TOO_LARGE: &str = "The selected skill and message exceed Aiden’s invocation limit.";

/// `isVisualSnapshotAttachmentId(id)`.
pub fn is_visual_snapshot_attachment_id(id: &str) -> bool {
    SNAPSHOT_ID.as_ref().is_some_and(|regex| regex.is_match(id))
}

/// `visionAttachmentAlias`: a generation-local opaque reference for an attached image, with no
/// path, URL, chat identity or provider information.
pub fn vision_attachment_alias(id: &str) -> String {
    let cleaned: String =
        id.chars()
            .map(|character| {
                if character.is_ascii_alphanumeric() || character == '_' || character == '-' { character } else { '_' }
            })
            .take(96)
            .collect();
    format!("image_{cleaned}")
}

/// Grabbed browser elements (`renderer/shared/browser-element-grab.ts`), injected until the
/// computer-use milestone ports them. The default formats nothing and recognizes no thumbnails.
pub trait GrabbedElementPrompt {
    /// `isGrabbedElementThumbnailId(id)`.
    fn is_thumbnail_id(&self, _id: &str) -> bool {
        false
    }
    /// `formatGrabbedElementsForPrompt(elements, { includeThumbnailNote })`.
    fn format(&self, _elements: &[Value], _include_thumbnail_note: bool) -> String {
        String::new()
    }
}

/// No grabbed-element support.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoGrabbedElements;

impl GrabbedElementPrompt for NoGrabbedElements {}

/// Standard grabbed-element prompt formatter (`renderer/shared/browser-element-grab.ts`).
#[derive(Debug, Clone, Copy, Default)]
pub struct StandardGrabbedElements;

impl GrabbedElementPrompt for StandardGrabbedElements {
    fn is_thumbnail_id(&self, id: &str) -> bool {
        aiden_shared::browser_element_grab::is_grabbed_element_thumbnail_id(id)
    }

    fn format(&self, elements: &[Value], include_thumbnail_note: bool) -> String {
        let array = Value::Array(elements.to_vec());
        let Ok(Some(parsed)) = aiden_shared::browser_element_grab::parse_grabbed_elements(
            Some(&array),
            aiden_shared::browser_element_grab::GrabbedElementsParseMode::Stored,
        ) else {
            return String::new();
        };
        aiden_shared::browser_element_grab::format_grabbed_elements_for_prompt(&parsed, include_thumbnail_note)
    }
}

/// The model fields an assistant Pi message records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PiModelRef {
    /// `model.id`.
    pub id: String,
    /// `model.api`.
    pub api: String,
    /// `model.provider`.
    pub provider: String,
}

/// `ZERO_USAGE`.
pub fn zero_usage() -> Value {
    aiden_json::json!({
        "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 0,
        "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0 }
    })
}

fn has_data(attachment: &Attachment) -> bool {
    attachment.data.as_deref().is_some_and(|data| !data.is_empty())
}

fn text_file_block(attachment: &Attachment, text: &str) -> String {
    format!("Attached file: {}\n```\n{text}\n```", attachment.name.as_str())
}

fn text_part(text: &str) -> Value {
    let mut part = Object::new();
    part.insert("type", Value::from("text"));
    part.insert("text", Value::from(text));
    Value::Object(part)
}

fn image_part(data: &str, mime_type: &str) -> Value {
    let mut part = Object::new();
    part.insert("type", Value::from("image"));
    part.insert("data", Value::from(data));
    part.insert("mimeType", Value::from(mime_type));
    Value::Object(part)
}

fn thumbnail_id(element: &Value) -> Option<&str> {
    element.get("thumbnailAttachmentId").and_then(Value::as_str)
}

/// The inputs of `userMessage`.
struct UserMessage<'a> {
    content: &'a JsString,
    attachments: Option<&'a [Attachment]>,
    supports_images: bool,
    supports_pdf: bool,
    timestamp: f64,
    content_first: bool,
    include_text_attachments: bool,
    grabbed_elements: Option<&'a [Value]>,
    include_grabbed_elements: bool,
}

fn user_message(input: &UserMessage<'_>, grab: &dyn GrabbedElementPrompt) -> Value {
    let grabbed = input.grabbed_elements.filter(|elements| !elements.is_empty());
    let has_grabbed_text = input.include_grabbed_elements && grabbed.is_some();
    let simple = |content: Value| {
        let mut message = Object::new();
        message.insert("role", Value::from("user"));
        message.insert("content", content);
        message.insert("timestamp", num(input.timestamp));
        Value::Object(message)
    };
    let attachments = input.attachments.unwrap_or(&[]);
    if attachments.is_empty() && !has_grabbed_text {
        return simple(Value::String(input.content.clone()));
    }
    let non_grab: Vec<&Attachment> =
        attachments.iter().filter(|attachment| !grab.is_thumbnail_id(&attachment.id)).collect();
    let text_prefix = if input.include_text_attachments {
        attachments
            .iter()
            .filter(|attachment| attachment.kind == AttachmentKind::Text)
            .filter_map(|attachment| {
                let text = attachment.text.as_ref().map(JsString::as_str).filter(|text| !text.is_empty())?;
                Some(text_file_block(attachment, text))
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    } else {
        String::new()
    };
    let readable_images: Vec<&Attachment> = attachments
        .iter()
        .filter(|attachment| attachment.kind == AttachmentKind::Image && has_data(attachment))
        .collect();
    let readable = |id: &str| readable_images.iter().rev().find(|attachment| attachment.id == id).copied();
    let grabbed_text = match grabbed.filter(|_| has_grabbed_text) {
        Some(elements) => {
            let for_prompt: Vec<Value> = elements
                .iter()
                .map(|element| match thumbnail_id(element) {
                    Some(id) if input.supports_images && !id.is_empty() && readable(id).is_some() => element.clone(),
                    None if element.get("thumbnailAttachmentId").is_none() => element.clone(),
                    _ => {
                        let mut without = element.as_object().cloned().unwrap_or_default();
                        without.remove("thumbnailAttachmentId");
                        Value::Object(without)
                    }
                })
                .collect();
            grab.format(&for_prompt, input.supports_images)
        }
        None => String::new(),
    };
    let image_references = if input.supports_images {
        String::new()
    } else {
        non_grab
            .iter()
            .filter(|attachment| attachment.kind == AttachmentKind::Image && has_data(attachment))
            .map(|attachment| {
                format!(
                    "Attached image reference: {} ({}).",
                    vision_attachment_alias(&attachment.id),
                    attachment.name.as_str()
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    let pdfs: Vec<(&Attachment, &str)> = non_grab
        .iter()
        .filter(|attachment| attachment.kind == AttachmentKind::Document && has_data(attachment))
        .filter_map(|attachment| Some((*attachment, attachment.data.as_deref()?)))
        .collect();
    for (pdf, data) in &pdfs {
        aiden_shared::pdf_names::remember_pdf_name(data, &pdf.name);
    }
    let pdf_texts = if input.supports_pdf {
        String::new()
    } else {
        pdfs.iter().map(|(pdf, data)| aiden_pdf::attached_pdf_text(data, &pdf.name)).collect::<Vec<_>>().join("\n\n")
    };
    // An image whose stored file is gone is named, so the model knows one was shared. So is a PDF.
    let unavailable_images = non_grab
        .iter()
        .filter(|attachment| attachment.kind == AttachmentKind::Image && !has_data(attachment))
        .map(|attachment| format!("[Image unavailable: {}]", attachment.name.as_str()))
        .collect::<Vec<_>>()
        .join("\n");
    let unavailable_documents = non_grab
        .iter()
        .filter(|attachment| attachment.kind == AttachmentKind::Document && !has_data(attachment))
        .map(|attachment| format!("[Document unavailable: {}]", attachment.name.as_str()))
        .collect::<Vec<_>>()
        .join("\n");
    let content = input.content.as_str();
    let (first, last) = if input.content_first { (content, "") } else { ("", content) };
    let ordered = [
        first,
        &text_prefix,
        &pdf_texts,
        &grabbed_text,
        last,
        &image_references,
        &unavailable_images,
        &unavailable_documents,
    ];
    let combined = ordered.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("\n\n");
    let mut parts = Vec::new();
    if !combined.is_empty() {
        parts.push(text_part(&combined));
    }
    if input.supports_images {
        for attachment in &non_grab {
            if attachment.kind == AttachmentKind::Image
                && let Some(data) = attachment.data.as_deref().filter(|data| !data.is_empty())
            {
                parts.push(image_part(data, &attachment.mime_type));
            }
        }
        let mut emitted: HashSet<&str> = HashSet::new();
        for element in input.grabbed_elements.unwrap_or(&[]) {
            let Some(id) = thumbnail_id(element).filter(|id| !id.is_empty()) else { continue };
            if emitted.contains(id) {
                continue;
            }
            if let Some(thumb) = readable(id)
                && let Some(data) = thumb.data.as_deref().filter(|data| !data.is_empty())
            {
                emitted.insert(id);
                parts.push(image_part(data, &thumb.mime_type));
            }
        }
    }
    if input.supports_pdf {
        parts.extend(pdfs.iter().map(|(pdf, data)| image_part(data, &pdf.mime_type)));
    }
    if parts.is_empty() { simple(Value::String(input.content.clone())) } else { simple(Value::Array(parts)) }
}

/// `chatUserTextWithAttachments`: the ordinary bounded text payload before Pi wraps an explicit
/// skill invocation. `max_bytes` counts UTF-8 bytes (`Number.MAX_SAFE_INTEGER` when unbounded).
pub fn chat_user_text_with_attachments(
    content: &str,
    attachments: Option<&[Attachment]>,
    max_bytes: f64,
    grabbed_elements: Option<&[Value]>,
    grab: &dyn GrabbedElementPrompt,
) -> Result<String, SkillInvocationError> {
    let too_large =
        || SkillInvocationError::new(SkillInvocationErrorCode::InstructionsTooLarge, SKILL_INVOCATION_TOO_LARGE);
    let mut text_files: Vec<String> = Vec::new();
    let mut total = content.len() as f64;
    for attachment in attachments.unwrap_or(&[]) {
        if attachment.kind == AttachmentKind::Text
            && let Some(text) = &attachment.text
        {
            let block = text_file_block(attachment, text.as_str());
            total += block.len() as f64;
            if !text_files.is_empty() || !content.is_empty() {
                total += 2.0;
            }
            if total > max_bytes {
                return Err(too_large());
            }
            text_files.push(block);
        }
    }
    let grabbed_text = match grabbed_elements.filter(|elements| !elements.is_empty()) {
        Some(elements) => grab.format(elements, false),
        None => String::new(),
    };
    if !grabbed_text.is_empty() {
        total += grabbed_text.len() as f64;
        if !text_files.is_empty() || !content.is_empty() {
            total += 2.0;
        }
    }
    if total > max_bytes {
        return Err(too_large());
    }
    let prefix = text_files.join("\n\n");
    Ok([prefix.as_str(), grabbed_text.as_str(), content]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n"))
}

/// One message of a renderer start payload (`ChatStartParams["messages"][number]`).
#[derive(Debug, Clone, PartialEq)]
pub struct StartMessage {
    /// User or assistant.
    pub role: ChatRole,
    /// Visible text.
    pub content: JsString,
    /// Attachments.
    pub attachments: Option<Vec<Attachment>>,
    /// Raw `GrabbedElementContextV1` values.
    pub grabbed_elements: Option<Vec<Value>>,
}

/// `draftUserPiMessage`: a not-yet-sent draft exactly as the next request will carry it.
pub fn draft_user_pi_message(
    content: &JsString,
    attachments: Option<&[Attachment]>,
    supports_images: bool,
    supports_pdf: bool,
    grabbed_elements: Option<&[Value]>,
    now: f64,
    grab: &dyn GrabbedElementPrompt,
) -> Value {
    user_message(
        &UserMessage {
            content,
            attachments,
            supports_images,
            supports_pdf,
            timestamp: now,
            content_first: false,
            include_text_attachments: true,
            grabbed_elements,
            include_grabbed_elements: true,
        },
        grab,
    )
}

fn assistant_text_message(content: &JsString, model: &PiModelRef, timestamp: f64) -> Value {
    let mut part = Object::new();
    part.insert("type", Value::from("text"));
    part.insert("text", Value::String(content.clone()));
    let mut message = Object::new();
    message.insert("role", Value::from("assistant"));
    message.insert("content", Value::Array(vec![Value::Object(part)]));
    message.insert("api", Value::from(model.api.as_str()));
    message.insert("provider", Value::from(model.provider.as_str()));
    message.insert("model", Value::from(model.id.as_str()));
    message.insert("usage", zero_usage());
    message.insert("stopReason", Value::from("stop"));
    message.insert("timestamp", num(timestamp));
    Value::Object(message)
}

/// `toPiMessages`: rehydrates a start payload's history using the generation's exact image and PDF
/// gates.
pub fn to_pi_messages(
    messages: &[StartMessage],
    model: &PiModelRef,
    supports_images: bool,
    supports_pdf: bool,
    now: f64,
    grab: &dyn GrabbedElementPrompt,
) -> Vec<Value> {
    messages
        .iter()
        .map(|message| {
            if message.role == ChatRole::Assistant {
                return assistant_text_message(&message.content, model, now);
            }
            user_message(
                &UserMessage {
                    content: &message.content,
                    attachments: message.attachments.as_deref(),
                    supports_images,
                    supports_pdf,
                    timestamp: now,
                    content_first: false,
                    include_text_attachments: true,
                    grabbed_elements: message.grabbed_elements.as_deref(),
                    include_grabbed_elements: true,
                },
                grab,
            )
        })
        .collect()
}

fn grabbed_of(message: &ChatMessage) -> Option<&[Value]> {
    message.extra.get("grabbedElements").and_then(Value::as_array).map(Vec::as_slice)
}

/// `chatMessageToPiMessage`: rehydrates one stored chat message for Pi's private session
/// journal, keeping the persisted timestamp. With `supports_pdf` a PDF is a part of its own, as the
/// journal keeps it; without, its text is read here, which can take seconds the first time.
pub fn chat_message_to_pi_message(
    message: &ChatMessage,
    model: &PiModelRef,
    supports_images: bool,
    supports_pdf: bool,
    current_turn_content: Option<&JsString>,
    grab: &dyn GrabbedElementPrompt,
) -> Value {
    if message.role == ChatRole::User
        && let Some(current) = current_turn_content
    {
        return user_message(
            &UserMessage {
                content: current,
                attachments: message.attachments.as_deref(),
                supports_images,
                supports_pdf,
                timestamp: message.created_at,
                content_first: true,
                include_text_attachments: false,
                grabbed_elements: grabbed_of(message),
                include_grabbed_elements: false,
            },
            grab,
        );
    }
    if message.role == ChatRole::Assistant {
        if let Some(pi) = message.extra.get("pi").filter(|pi| aiden_shared::js::truthy(Some(pi))) {
            return pi.clone();
        }
        let displayed = if aiden_shared::js::trim(message.content.as_str()).is_empty() {
            message
                .attachments
                .as_deref()
                .unwrap_or(&[])
                .iter()
                .filter(|attachment| !is_visual_snapshot_attachment_id(&attachment.id))
                .filter(|attachment| attachment.kind == AttachmentKind::Image)
                .count()
        } else {
            0
        };
        let content = if displayed > 0 {
            JsString::from(format!(
                "[Assistant displayed {displayed} inline image{}.]",
                if displayed == 1 { "" } else { "s" }
            ))
        } else {
            message.content.clone()
        };
        return assistant_text_message(&content, model, message.created_at);
    }
    user_message(
        &UserMessage {
            content: &message.content,
            attachments: message.attachments.as_deref(),
            supports_images,
            supports_pdf,
            timestamp: message.created_at,
            content_first: false,
            include_text_attachments: true,
            grabbed_elements: if message.role == ChatRole::User { grabbed_of(message) } else { None },
            include_grabbed_elements: true,
        },
        grab,
    )
}

/// Remembers the names of the PDFs these messages carry: a journal keeps their bytes alone.
pub fn remember_pdf_names<'a>(messages: impl IntoIterator<Item = &'a ChatMessage>) {
    let files = messages.into_iter().flat_map(|message| message.attachments.iter().flatten());
    for pdf in files.filter(|file| file.kind == AttachmentKind::Document) {
        if let Some(data) = pdf.data.as_deref().filter(|data| !data.is_empty()) {
            aiden_shared::pdf_names::remember_pdf_name(data, &pdf.name);
        }
    }
}

/// `draftAttachmentsForProjection` for the context meter: these files at what a request with them
/// will cost, without their bytes. A PDF the model takes as a file counts like an image; of another
/// at most [`aiden_pdf::MAX_PDF_TEXT_CHARS`] of text are sent.
pub fn attachments_for_pricing(attachments: &[Attachment], supports_pdf: bool) -> Vec<Attachment> {
    let priced = |attachment: &Attachment| {
        let (kind, data, text) = match attachment.kind {
            AttachmentKind::Text => (AttachmentKind::Text, None, attachment.text.clone()),
            AttachmentKind::Document if !supports_pdf => {
                let text = "x".repeat(aiden_pdf::priced_text_chars(attachment.size));
                (AttachmentKind::Text, None, Some(JsString::from(text)))
            }
            kind => (kind, Some("x".to_owned()), None),
        };
        Attachment {
            id: attachment.id.clone(),
            name: attachment.name.clone(),
            mime_type: attachment.mime_type.clone(),
            kind,
            size: attachment.size,
            data,
            sha256: None,
            width: None,
            height: None,
            url: None,
            text,
            extra: Default::default(),
        }
    };
    attachments.iter().map(priced).collect()
}
