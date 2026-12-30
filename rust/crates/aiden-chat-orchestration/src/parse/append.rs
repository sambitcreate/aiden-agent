//! `main/handlers/chat-append-params.ts`: the `chat:appendTurn` envelope, with
//! `main/services/chat-message-contract.ts` and `main/services/attachment-contract.ts` (append
//! mode) folded in.
//!
//! Renderer appends accept only user messages, every key is checked, every selector is bounded,
//! and the retained-byte charge the admission gates read is computed here. Images keep their
//! exact raster allow-list and signature check so a mismatched `mimeType` can never reach a model.

use aiden_json::Value;
use aiden_protocol::chat_message_contract::{
    MAX_CHAT_ID_BYTES, MAX_CHAT_ID_CHARS, MAX_CHAT_MESSAGE_CONTENT_BYTES, MAX_MODEL_ID_BYTES, MAX_MODEL_ID_CHARS,
    MAX_PROVIDER_ID_BYTES, MAX_PROVIDER_ID_CHARS,
};
use aiden_shared::attachment_contract::{
    MAX_ATTACHMENT_INLINE_BYTES, MAX_ATTACHMENTS_PER_MESSAGE, MAX_INLINE_IMAGE_BYTES, MAX_INLINE_PDF_BYTES,
    is_canonical_document_mime_type, is_canonical_raster_image_mime_type,
};
use aiden_shared::skill_provenance::{
    SAFE_NAME_CHARACTERS, SKILL_SOURCES, SkillInvocationError, normalize_safe_skill_text, skill_source,
};

use super::{ParseError, bounded_string, has_exact_keys, js_len, keys_within};

/// `MESSAGE_KEYS`.
const MESSAGE_KEYS: [&str; 5] = ["attachments", "content", "grabbedElements", "model", "role"];
/// `META_KEYS`.
const META_KEYS: [&str; 6] = ["autoTitle", "inputSource", "model", "providerId", "skillInvocation", "turnId"];
/// `FIXED_APPEND_REPRESENTATION_BYTES`.
const FIXED_APPEND_REPRESENTATION_BYTES: f64 = 256.0;
/// `MAX_ATTACHMENT_ID_CHARS`.
const MAX_ATTACHMENT_ID_CHARS: usize = 256;
/// `MAX_ATTACHMENT_NAME_CHARS`.
const MAX_ATTACHMENT_NAME_CHARS: usize = 512;
/// `MAX_MIME_TYPE_CHARS`.
const MAX_MIME_TYPE_CHARS: usize = 128;
/// `MAX_TEXT_CHARS`.
const MAX_TEXT_CHARS: usize = 100_000;
/// `MAX_LEGACY_TEXT_CHARS` = `MAX_TEXT_CHARS + "\n… [truncated]".length`.
const MAX_LEGACY_TEXT_CHARS: usize = MAX_TEXT_CHARS + 14;
/// `MAX_IMAGE_SIGNATURE_BYTES`.
const MAX_IMAGE_SIGNATURE_BYTES: usize = 4096;
/// `IMAGE_ATTACHMENT_KEYS` and `DOCUMENT_ATTACHMENT_KEYS`.
const IMAGE_ATTACHMENT_KEYS: [&str; 6] = ["id", "name", "mimeType", "kind", "size", "data"];
/// `TEXT_ATTACHMENT_KEYS`.
const TEXT_ATTACHMENT_KEYS: [&str; 6] = ["id", "name", "mimeType", "kind", "size", "text"];

fn base64_value(c: u8) -> Option<u8> {
    match c {
        b'A'..=b'Z' => Some(c - b'A'),
        b'a'..=b'z' => Some(c - b'a' + 26),
        b'0'..=b'9' => Some(c - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

/// `base64DecodedBytes`: the decoded length of canonical padded base64, or `None`.
fn base64_decoded_bytes(value: &str) -> Option<u64> {
    let bytes = value.as_bytes();
    if bytes.is_empty() || !bytes.len().is_multiple_of(4) {
        return None;
    }
    let padding = bytes.iter().rev().take(2).take_while(|b| **b == b'=').count();
    let body_end = bytes.len() - padding;
    if bytes[..body_end].iter().any(|b| base64_value(*b).is_none()) {
        return None;
    }
    if bytes[body_end..].iter().any(|b| *b != b'=') {
        return None;
    }
    if padding > 2 {
        return None;
    }
    let last = base64_value(*bytes.get(body_end.checked_sub(1)?)?)?;
    if (padding == 2 && last & 15 != 0) || (padding == 1 && last & 3 != 0) {
        return None;
    }
    Some((bytes.len() / 4 * 3 - padding) as u64)
}

/// Strict canonical base64 decoding, for the signature prefix of an already validated image.
fn decode_base64(value: &str) -> Option<Vec<u8>> {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for chunk in bytes.chunks(4) {
        let padding = chunk.iter().rev().take_while(|b| **b == b'=').count();
        let body = &chunk[..chunk.len() - padding];
        let mut acc: u32 = 0;
        for byte in body {
            acc = (acc << 6) | u32::from(base64_value(*byte)?);
        }
        match body.len() {
            4 => out.extend_from_slice(&[(acc >> 16) as u8, (acc >> 8) as u8, acc as u8]),
            3 => out.extend_from_slice(&[(acc >> 10) as u8, (acc >> 2) as u8]),
            2 => out.push((acc >> 4) as u8),
            _ => return None,
        }
    }
    Some(out)
}

fn ascii(bytes: &[u8], offset: usize, length: usize) -> &str {
    let end = offset.saturating_add(length);
    if end > bytes.len() {
        return "";
    }
    std::str::from_utf8(&bytes[offset..end]).unwrap_or("")
}

fn iso_base_media_brands(bytes: &[u8]) -> Vec<String> {
    if bytes.len() < 12 || ascii(bytes, 4, 4) != "ftyp" {
        return Vec::new();
    }
    let mut brands = vec![ascii(bytes, 8, 4).to_owned()];
    let declared = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    let available = if declared >= 16 { declared.min(bytes.len()) } else { bytes.len() };
    let mut offset = 16;
    while offset + 4 <= available {
        brands.push(ascii(bytes, offset, 4).to_owned());
        offset += 4;
    }
    brands
}

/// `imageBytesMatchMime`: the canonical raster MIME must match the bytes main retains.
pub fn image_bytes_match_mime(bytes: &[u8], mime_type: &str) -> bool {
    match mime_type {
        "image/png" => bytes.len() >= 8 && bytes[..8] == [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a],
        "image/jpeg" => bytes.len() >= 3 && bytes[..3] == [0xff, 0xd8, 0xff],
        "image/gif" => ascii(bytes, 0, 6) == "GIF87a" || ascii(bytes, 0, 6) == "GIF89a",
        "image/webp" => ascii(bytes, 0, 4) == "RIFF" && ascii(bytes, 8, 4) == "WEBP",
        "image/bmp" => bytes.len() >= 2 && bytes[..2] == [0x42, 0x4d],
        "image/heic" => {
            let brands = iso_base_media_brands(bytes);
            ["heic", "heix", "hevc", "hevx", "heim", "heis"].iter().any(|brand| brands.iter().any(|b| b == brand))
        }
        "image/heif" => {
            let brands = iso_base_media_brands(bytes);
            ["mif1", "msf1", "heif"].iter().any(|brand| brands.iter().any(|b| b == brand))
        }
        _ => false,
    }
}

fn decoded_base64_prefix(value: &str) -> Vec<u8> {
    let encoded_chars = value.len().min(MAX_IMAGE_SIGNATURE_BYTES.div_ceil(3) * 4);
    decode_base64(&value[..encoded_chars]).unwrap_or_default()
}

/// One parsed attachment, in the shape a new message carries.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedAttachment {
    /// Attachment id.
    pub id: String,
    /// File name.
    pub name: String,
    /// MIME type.
    pub mime_type: String,
    /// Image, text or PDF.
    pub kind: ParsedAttachmentKind,
    /// Size in bytes.
    pub size: f64,
    /// Base64 bytes of an image or a PDF.
    pub data: Option<String>,
    /// Text body.
    pub text: Option<String>,
}

/// [`ParsedAttachment::kind`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParsedAttachmentKind {
    /// `text`.
    Text,
    /// `image`.
    Image,
    /// `document`: a PDF.
    Document,
}

fn attachment_bounded(
    value: Option<&Value>,
    field: &str,
    max_chars: usize,
    allow_empty: bool,
) -> Result<String, ParseError> {
    let Some(value) = value.and_then(Value::as_str) else {
        return Err(ParseError::new(format!("Invalid attachment {field}.")));
    };
    let chars = js_len(value);
    if (!allow_empty && chars == 0) || chars > max_chars {
        return Err(ParseError::new(format!("Invalid attachment {field}.")));
    }
    Ok(value.to_owned())
}

fn parse_attachment(value: &Value, index: usize) -> Result<ParsedAttachment, ParseError> {
    let Some(attachment) = value.as_object() else {
        return Err(ParseError::new(format!("Invalid attachment at index {index}.")));
    };
    match attachment.get("kind").and_then(Value::as_str) {
        Some("text") if !has_exact_keys(attachment, &TEXT_ATTACHMENT_KEYS) => {
            return Err(ParseError::new(format!("Invalid attachment fields at index {index}.")));
        }
        Some("image" | "document") if !has_exact_keys(attachment, &IMAGE_ATTACHMENT_KEYS) => {
            return Err(ParseError::new(format!("Invalid attachment fields at index {index}.")));
        }
        _ => {}
    }
    let id = attachment_bounded(attachment.get("id"), "id", MAX_ATTACHMENT_ID_CHARS, false)?;
    let name = attachment_bounded(attachment.get("name"), "name", MAX_ATTACHMENT_NAME_CHARS, false)?;
    let mime_type = attachment_bounded(attachment.get("mimeType"), "mimeType", MAX_MIME_TYPE_CHARS, false)?;
    let size = attachment
        .get("size")
        .and_then(Value::as_f64)
        .filter(|size| super::is_safe_integer(*size) && *size >= 0.0)
        .ok_or_else(|| ParseError::new("Invalid attachment size."))?;
    if attachment.get("kind").and_then(Value::as_str) == Some("text") {
        let text = attachment_bounded(attachment.get("text"), "text", MAX_LEGACY_TEXT_CHARS, true)?;
        return Ok(ParsedAttachment {
            id,
            name,
            mime_type,
            kind: ParsedAttachmentKind::Text,
            size,
            data: None,
            text: Some(text),
        });
    }
    if attachment.get("kind").and_then(Value::as_str) == Some("image") {
        let data = attachment.get("data").and_then(Value::as_str);
        let max_base64_chars = MAX_INLINE_IMAGE_BYTES.div_ceil(3) * 4;
        let decoded_bytes = data.filter(|data| data.len() as u64 <= max_base64_chars).and_then(base64_decoded_bytes);
        if !is_canonical_raster_image_mime_type(&mime_type) || decoded_bytes.is_none() {
            return Err(ParseError::new("Invalid image attachment data."));
        }
        let decoded_bytes = decoded_bytes.unwrap_or_default();
        if decoded_bytes > MAX_INLINE_IMAGE_BYTES || decoded_bytes as f64 != size {
            return Err(ParseError::new("Invalid image attachment size."));
        }
        let data = data.unwrap_or_default();
        if !image_bytes_match_mime(&decoded_base64_prefix(data), &mime_type) {
            return Err(ParseError::new("Image attachment bytes do not match the declared image type."));
        }
        return Ok(ParsedAttachment {
            id,
            name,
            mime_type,
            kind: ParsedAttachmentKind::Image,
            size,
            data: Some(data.to_owned()),
            text: None,
        });
    }
    if attachment.get("kind").and_then(Value::as_str) == Some("document") {
        let data = attachment.get("data").and_then(Value::as_str);
        let max_base64_chars = MAX_INLINE_PDF_BYTES.div_ceil(3) * 4;
        let decoded_bytes = data.filter(|data| data.len() as u64 <= max_base64_chars).and_then(base64_decoded_bytes);
        let (Some(data), Some(decoded_bytes), true) =
            (data, decoded_bytes, is_canonical_document_mime_type(&mime_type))
        else {
            return Err(ParseError::new("Invalid document attachment data."));
        };
        if decoded_bytes == 0 || decoded_bytes > MAX_INLINE_PDF_BYTES || decoded_bytes as f64 != size {
            return Err(ParseError::new("Invalid document attachment size."));
        }
        if !aiden_pdf::is_pdf(&decoded_base64_prefix(data)) {
            return Err(ParseError::new("Document attachment bytes are not a valid PDF."));
        }
        return Ok(ParsedAttachment {
            id,
            name,
            mime_type,
            kind: ParsedAttachmentKind::Document,
            size,
            data: Some(data.to_owned()),
            text: None,
        });
    }
    Err(ParseError::new("Invalid attachment kind."))
}

/// `parseAttachments`: the append-mode admission.
pub fn parse_attachments(value: Option<&Value>) -> Result<Option<Vec<ParsedAttachment>>, ParseError> {
    let Some(value) = value else { return Ok(None) };
    let Some(items) = value.as_array() else { return Err(ParseError::new("Invalid message attachments.")) };
    if items.len() > MAX_ATTACHMENTS_PER_MESSAGE {
        return Err(ParseError::new("Invalid message attachments."));
    }
    let mut declared_binary_bytes = 0.0_f64;
    for candidate in items {
        let Some(record) = candidate.as_object() else { continue };
        if !matches!(record.get("kind").and_then(Value::as_str), Some("image" | "document")) {
            continue;
        }
        let Some(size) = record.get("size").and_then(Value::as_f64).filter(|size| super::is_safe_integer(*size)) else {
            continue;
        };
        declared_binary_bytes += size.max(0.0);
        if declared_binary_bytes > MAX_ATTACHMENT_INLINE_BYTES as f64 {
            return Err(ParseError::new("Message attachments exceed the aggregate inline-data limit."));
        }
    }
    let mut parsed = Vec::with_capacity(items.len());
    let mut inline_bytes = 0.0_f64;
    for (index, candidate) in items.iter().enumerate() {
        let attachment = parse_attachment(candidate, index)?;
        inline_bytes += match attachment.kind {
            ParsedAttachmentKind::Image | ParsedAttachmentKind::Document => attachment.size,
            ParsedAttachmentKind::Text => attachment.text.as_deref().map_or(0.0, |text| text.len() as f64),
        };
        if inline_bytes > MAX_ATTACHMENT_INLINE_BYTES as f64 {
            return Err(ParseError::new("Message attachments exceed the aggregate inline-data limit."));
        }
        parsed.push(attachment);
    }
    Ok(Some(parsed))
}

/// `attachmentRepresentationBytes`: conservative bytes retained across persistence.
pub fn attachment_representation_bytes(attachments: Option<&[ParsedAttachment]>) -> f64 {
    let mut bytes = 0.0;
    for attachment in attachments.unwrap_or_default() {
        bytes += attachment.id.len() as f64;
        bytes += attachment.name.len() as f64;
        bytes += attachment.mime_type.len() as f64;
        bytes += match attachment.kind {
            ParsedAttachmentKind::Image | ParsedAttachmentKind::Document => {
                attachment.data.as_deref().map_or(0.0, |data| js_len(data) as f64)
            }
            ParsedAttachmentKind::Text => attachment.text.as_deref().map_or(0.0, |text| text.len() as f64),
        };
        bytes += 128.0;
    }
    bytes
}

/// `SkillInvocationV1`: an opaque, live reference to a skill for one turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSkillInvocation {
    /// `sk1_` + 43 characters.
    pub invocation_id: String,
    /// Normalized display hint.
    pub display_name: String,
    /// One of `SKILL_SOURCES`.
    pub source: &'static str,
}

/// `isOpaqueSkillInvocationId`: `^sk1_[A-Za-z0-9_-]{43}$`.
fn is_opaque_skill_invocation_id(value: &str) -> bool {
    let Some(rest) = value.strip_prefix("sk1_") else { return false };
    rest.len() == 43 && rest.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

/// `parseSkillInvocationV1`.
pub fn parse_skill_invocation(value: &Value) -> Result<ParsedSkillInvocation, ParseError> {
    let invalid = |message: &str| ParseError::new(message.to_owned());
    let from_skill_error = |error: SkillInvocationError| ParseError::new(error.message);
    let Some(record) = value.as_object() else {
        return Err(invalid("Invalid skill invocation reference."));
    };
    if record.get("version").and_then(Value::as_f64) != Some(1.0) || skill_source(record.get("source")).is_none() {
        return Err(invalid("Invalid skill invocation reference."));
    }
    if !keys_within(record, &["displayName", "invocationId", "source", "version"]) || record.len() != 4 {
        return Err(invalid("Invalid skill invocation fields."));
    }
    let invocation_id =
        record.get("invocationId").and_then(Value::as_str).filter(|id| is_opaque_skill_invocation_id(id));
    let Some(invocation_id) = invocation_id else { return Err(invalid("Invalid skill invocation ID.")) };
    let display_name = normalize_safe_skill_text(
        record.get("displayName").and_then(Value::as_str),
        "skill display name",
        SAFE_NAME_CHARACTERS,
        false,
    )
    .map_err(from_skill_error)?;
    Ok(ParsedSkillInvocation {
        invocation_id: invocation_id.to_owned(),
        display_name,
        source: skill_source(record.get("source")).unwrap_or(SKILL_SOURCES[0]),
    })
}

/// `ChatInputSourceV1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatInputSource {
    /// `voice`.
    Voice,
}

/// `parseChatInputSourceStrict`.
fn parse_input_source_strict(value: Option<&Value>) -> Result<Option<ChatInputSource>, ParseError> {
    match value {
        None => Ok(None),
        Some(value) if value.as_str() == Some("voice") => Ok(Some(ChatInputSource::Voice)),
        Some(_) => Err(ParseError::new("Invalid chat message input source.")),
    }
}

/// Stand-in for `isSafeSubagentIdentifier` until `sanitizeSubagentSnapshotText` (secret detection)
/// is ported with subagents in v0.4. This check is stricter: `[A-Za-z0-9._:-]`, at most 160
/// characters, no separator-delimited slice longer than 12 characters (a UUID's longest group), and
/// no credential prefix as the first slice.
fn is_safe_turn_identifier(value: &str) -> bool {
    if value.is_empty() || value.len() > 160 {
        return false;
    }
    if !value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-')) {
        return false;
    }
    const SECRET_PREFIXES: [&str; 14] =
        ["sk", "pk", "rk", "ghp", "gho", "ghu", "ghs", "ghr", "xoxb", "xoxp", "xoxa", "akia", "aiza", "glpat"];
    let mut slices = value.split(['.', '_', ':', '-']);
    if slices.clone().any(|slice| slice.len() > 12) {
        return false;
    }
    !slices.next().is_some_and(|first| SECRET_PREFIXES.contains(&first.to_ascii_lowercase().as_str()))
}

/// `parseChatMessageContent`.
pub fn parse_chat_message_content(value: Option<&Value>) -> Result<(String, f64), ParseError> {
    let Some(content) = value.and_then(Value::as_str) else {
        return Err(ParseError::new("Invalid message text."));
    };
    if js_len(content) > MAX_CHAT_MESSAGE_CONTENT_BYTES || content.len() > MAX_CHAT_MESSAGE_CONTENT_BYTES {
        return Err(ParseError::new("Message text exceeds the 1 MB limit."));
    }
    Ok((content.to_owned(), content.len() as f64))
}

/// `ParsedChatAppend`.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedChatAppend {
    /// The chat the message is appended to.
    pub chat_id: String,
    /// The message role, always `user`.
    pub role: AppendedRole,
    /// The visible text.
    pub content: String,
    /// The message's own model, when supplied.
    pub message_model: Option<String>,
    /// Attachments, when supplied.
    pub attachments: Option<Vec<ParsedAttachment>>,
    /// Grabbed browser elements, when supplied.
    pub grabbed_elements: Option<Vec<aiden_shared::browser_element_grab::GrabbedElementContextV1>>,
    /// Provider from the metadata, when supplied.
    pub provider_id: Option<String>,
    /// Model from the metadata, when supplied.
    pub meta_model: Option<String>,
    /// Whether the chat may take its title from this message.
    pub auto_title: bool,
    /// The turn's identifier.
    pub turn_id: String,
    /// A skill invocation reference, when supplied.
    pub skill_reference: Option<ParsedSkillInvocation>,
    /// `voice` for input Aiden Live sent for the person.
    pub input_source: Option<ChatInputSource>,
    /// Conservative bytes retained across persistence.
    pub retained_bytes: f64,
}

/// [`ParsedChatAppend::role`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppendedRole {
    /// `user`.
    User,
}

/// `parseChatAppend(id, message, meta)`.
pub fn parse_chat_append(
    id: Option<&Value>,
    message: Option<&Value>,
    meta: Option<&Value>,
) -> Result<ParsedChatAppend, ParseError> {
    let chat_id = bounded_string(id, "chat id", MAX_CHAT_ID_CHARS, MAX_CHAT_ID_BYTES, false)?.unwrap_or_default();
    let chat_id_bytes = chat_id.len() as f64;
    let Some(message) = message.and_then(Value::as_object) else {
        return Err(ParseError::new("Invalid chat message envelope."));
    };
    if !keys_within(message, &MESSAGE_KEYS) {
        return Err(ParseError::new("Invalid chat message fields."));
    }
    let Some(meta) = meta.and_then(Value::as_object) else {
        return Err(ParseError::new("Invalid chat message metadata envelope."));
    };
    if !keys_within(meta, &META_KEYS) {
        return Err(ParseError::new("Invalid chat message metadata fields."));
    }
    if message.get("role").and_then(Value::as_str) != Some("user") {
        return Err(ParseError::new("Renderer chat appends accept only user messages."));
    }
    let (content, content_bytes) = parse_chat_message_content(message.get("content"))?;
    let message_model =
        bounded_string(message.get("model"), "message model", MAX_MODEL_ID_CHARS, MAX_MODEL_ID_BYTES, true)?;
    let attachments = parse_attachments(message.get("attachments"))?;
    let mut grabbed_elements = aiden_shared::browser_element_grab::parse_grabbed_elements(
        message.get("grabbedElements"),
        aiden_shared::browser_element_grab::GrabbedElementsParseMode::Append,
    )
    .map_err(ParseError::new)?;
    if let Some(elements) = grabbed_elements.as_mut() {
        let image_ids: std::collections::HashSet<&str> = attachments
            .as_deref()
            .unwrap_or_default()
            .iter()
            .filter(|a| a.kind == ParsedAttachmentKind::Image)
            .map(|a| a.id.as_str())
            .collect();
        for element in elements.iter_mut() {
            if let Some(thumb_id) = element.thumbnail_attachment_id.as_deref()
                && !image_ids.contains(thumb_id)
            {
                element.thumbnail_attachment_id = None;
            }
        }
    }
    let provider_id =
        bounded_string(meta.get("providerId"), "provider id", MAX_PROVIDER_ID_CHARS, MAX_PROVIDER_ID_BYTES, true)?;
    let meta_model = bounded_string(meta.get("model"), "metadata model", MAX_MODEL_ID_CHARS, MAX_MODEL_ID_BYTES, true)?;
    let auto_title = match meta.get("autoTitle") {
        None => false,
        Some(value) => value.as_bool().ok_or_else(|| ParseError::new("Invalid auto-title flag."))?,
    };
    let turn_id = bounded_string(
        meta.get("turnId"),
        "chat message turn identifier",
        MAX_CHAT_ID_CHARS,
        MAX_CHAT_ID_BYTES,
        false,
    )?
    .unwrap_or_default();
    if !is_safe_turn_identifier(&turn_id) {
        return Err(ParseError::new("Invalid chat message turn identifier."));
    }
    let skill_reference = match meta.get("skillInvocation") {
        None => None,
        Some(value) => Some(parse_skill_invocation(value)?),
    };
    let input_source = parse_input_source_strict(meta.get("inputSource"))?;
    let mut retained_bytes = FIXED_APPEND_REPRESENTATION_BYTES;
    retained_bytes += chat_id_bytes + content_bytes;
    retained_bytes += super::byte_len(message_model.as_ref());
    retained_bytes += super::byte_len(provider_id.as_ref()) + super::byte_len(meta_model.as_ref());
    retained_bytes += turn_id.len() as f64;
    retained_bytes += attachment_representation_bytes(attachments.as_deref());
    if let Some(elements) = &grabbed_elements {
        retained_bytes += aiden_shared::browser_element_grab::grabbed_elements_representation_bytes(elements) as f64;
    }
    if let Some(skill) = &skill_reference {
        retained_bytes += skill.invocation_id.len() as f64;
        retained_bytes += skill.display_name.len() as f64;
        retained_bytes += skill.source.len() as f64 + 64.0;
    }
    if !super::is_safe_integer(retained_bytes) {
        return Err(ParseError::new("Invalid chat message payload."));
    }
    Ok(ParsedChatAppend {
        chat_id,
        role: AppendedRole::User,
        content,
        message_model,
        attachments,
        grabbed_elements,
        provider_id,
        meta_model,
        auto_title,
        turn_id,
        skill_reference,
        input_source,
        retained_bytes,
    })
}
