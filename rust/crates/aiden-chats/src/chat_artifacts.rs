//! port-of: main/services/display-image-artifact-store.test.ts

//! Chat image artifacts and display-image limits (`renderer/shared/chat-artifacts.ts` image half,
//! `main/services/display-image-limits.ts`).
//!
//! Only the image artifact is ported here: it is what the display-image staging store persists and
//! what startup recovery appends to a chat.

use std::collections::HashSet;

use aiden_json::{Object, Value};
use base64::Engine as _;

/// `CHAT_ARTIFACT_VERSION`.
pub const CHAT_ARTIFACT_VERSION: f64 = 1.0;
/// `MAX_ID_CHARS`.
pub const MAX_ARTIFACT_ID_CHARS: usize = 256;
/// `MAX_NAME_CHARS`.
pub const MAX_ARTIFACT_NAME_CHARS: usize = 512;
/// `MAX_INLINE_IMAGE_BYTES`.
pub const MAX_INLINE_IMAGE_BYTES: usize = 8 * 1024 * 1024;
/// `MAX_ATTACHMENTS_PER_MESSAGE`.
pub const MAX_ATTACHMENTS_PER_MESSAGE: usize = 20;

/// `MAX_DISPLAY_IMAGE_DIMENSION`.
pub const MAX_DISPLAY_IMAGE_DIMENSION: u64 = 16_384;
/// `MAX_DISPLAY_IMAGE_PIXELS`.
pub const MAX_DISPLAY_IMAGE_PIXELS: u64 = 20_000_000;
/// `MAX_DISPLAY_IMAGE_PIXELS_PER_RESPONSE`.
pub const MAX_DISPLAY_IMAGE_PIXELS_PER_RESPONSE: u64 = 40_000_000;
/// `MAX_DISPLAY_IMAGE_PIXELS_PER_CHAT`.
pub const MAX_DISPLAY_IMAGE_PIXELS_PER_CHAT: u64 = 64_000_000;
/// `MAX_DISPLAY_IMAGE_BYTES_PER_RESPONSE`.
pub const MAX_DISPLAY_IMAGE_BYTES_PER_RESPONSE: u64 = 8 * 1024 * 1024;
/// `MAX_DISPLAY_IMAGE_BYTES_PER_CHAT`.
pub const MAX_DISPLAY_IMAGE_BYTES_PER_CHAT: u64 = 32 * 1024 * 1024;
/// `MAX_DISPLAY_IMAGES_PER_CHAT`.
pub const MAX_DISPLAY_IMAGES_PER_CHAT: u64 = 100;
/// `Number.MAX_SAFE_INTEGER`.
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

/// `DISPLAY_IMAGE_MIME_TYPES`.
pub const DISPLAY_IMAGE_MIME_TYPES: [&str; 5] = ["image/png", "image/jpeg", "image/gif", "image/webp", "image/bmp"];

/// `CANONICAL_RASTER_IMAGE_MIME_TYPES` (stored attachment types).
pub const CANONICAL_RASTER_IMAGE_MIME_TYPES: [&str; 7] =
    ["image/png", "image/jpeg", "image/gif", "image/webp", "image/bmp", "image/heic", "image/heif"];

/// `isCanonicalRasterImageMimeType`.
pub fn is_canonical_raster_image_mime_type(value: &str) -> bool {
    CANONICAL_RASTER_IMAGE_MIME_TYPES.contains(&value)
}

fn string_field<'v>(value: &'v Value, key: &str) -> Option<&'v str> {
    value.get(key).and_then(Value::as_str)
}

fn number_field(value: &Value, key: &str) -> Option<f64> {
    match value.get(key) {
        Some(Value::Number(number)) => Some(*number),
        _ => None,
    }
}

fn has_exact_keys(value: &Value, required: &[&str], optional: &[&str]) -> bool {
    let Some(object) = value.as_object() else { return false };
    object.keys().map(String::as_str).all(|key| required.contains(&key) || optional.contains(&key))
        && required.iter().all(|key| object.contains_key(key))
}

fn u32_be(bytes: &[u8], offset: usize) -> Option<u64> {
    Some(u64::from(u32::from_be_bytes([
        *bytes.get(offset)?,
        *bytes.get(offset + 1)?,
        *bytes.get(offset + 2)?,
        *bytes.get(offset + 3)?,
    ])))
}

fn u32_le(bytes: &[u8], offset: usize) -> Option<u64> {
    Some(u64::from(u32::from_le_bytes([
        *bytes.get(offset)?,
        *bytes.get(offset + 1)?,
        *bytes.get(offset + 2)?,
        *bytes.get(offset + 3)?,
    ])))
}

fn i32_le(bytes: &[u8], offset: usize) -> Option<i64> {
    Some(i64::from(i32::from_le_bytes([
        *bytes.get(offset)?,
        *bytes.get(offset + 1)?,
        *bytes.get(offset + 2)?,
        *bytes.get(offset + 3)?,
    ])))
}

fn u16_be(bytes: &[u8], offset: usize) -> Option<u64> {
    Some(u64::from(u16::from_be_bytes([*bytes.get(offset)?, *bytes.get(offset + 1)?])))
}

fn u16_le(bytes: &[u8], offset: usize) -> Option<u64> {
    Some(u64::from(u16::from_le_bytes([*bytes.get(offset)?, *bytes.get(offset + 1)?])))
}

fn u24_le(bytes: &[u8], offset: usize) -> Option<u64> {
    Some(
        u64::from(*bytes.get(offset)?)
            | (u64::from(*bytes.get(offset + 1)?) << 8)
            | (u64::from(*bytes.get(offset + 2)?) << 16),
    )
}

/// `decodedBase64Bytes`: the decoded length, or `None` for a non-canonical alphabet or padding.
pub fn decoded_base64_bytes(value: &str) -> Option<usize> {
    let max_chars = MAX_INLINE_IMAGE_BYTES.div_ceil(3) * 4;
    if value.is_empty() || !value.len().is_multiple_of(4) || value.len() > max_chars {
        return None;
    }
    let padding = if value.ends_with("==") {
        2
    } else if value.ends_with('=') {
        1
    } else {
        0
    };
    let body = &value[..value.len() - padding];
    let allowed = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'+' || byte == b'/';
    if !body.bytes().all(allowed) || !value[body.len()..].chars().all(|ch| ch == '=') {
        return None;
    }
    let final_value = match body.bytes().next_back() {
        Some(byte @ b'A'..=b'Z') => u32::from(byte - b'A'),
        Some(byte @ b'a'..=b'z') => u32::from(byte - b'a') + 26,
        Some(byte @ b'0'..=b'9') => u32::from(byte - b'0') + 52,
        Some(b'+') => 62,
        Some(b'/') => 63,
        _ => return None,
    };
    if (padding == 2 && final_value & 15 != 0) || (padding == 1 && final_value & 3 != 0) {
        return None;
    }
    Some(value.len() / 4 * 3 - padding)
}

fn skip_gif_sub_blocks(bytes: &[u8], start: usize) -> Option<usize> {
    let mut offset = start;
    while offset < bytes.len() {
        let size = usize::from(bytes[offset]);
        offset += 1;
        if size == 0 {
            return Some(offset);
        }
        if offset + size > bytes.len() {
            return None;
        }
        offset += size;
    }
    None
}

fn is_single_frame_gif(bytes: &[u8]) -> bool {
    if bytes.len() < 14 || bytes[bytes.len() - 1] != 0x3b {
        return false;
    }
    let canvas_width = u16_le(bytes, 6).unwrap_or(0);
    let canvas_height = u16_le(bytes, 8).unwrap_or(0);
    if canvas_width < 1 || canvas_height < 1 {
        return false;
    }
    let packed = bytes[10];
    let mut offset = 13usize;
    if packed & 0x80 != 0 {
        offset += 3 * 2usize.pow(u32::from(packed & 0x07) + 1);
    }
    let mut frames = 0;
    while offset < bytes.len() {
        let marker = bytes[offset];
        offset += 1;
        if marker == 0x3b {
            return frames == 1 && offset == bytes.len();
        }
        if marker == 0x21 {
            if offset >= bytes.len() {
                return false;
            }
            offset += 1;
            offset = match skip_gif_sub_blocks(bytes, offset) {
                Some(next) => next,
                None => return false,
            };
            continue;
        }
        if marker != 0x2c || offset + 9 > bytes.len() {
            return false;
        }
        frames += 1;
        if frames > 1 {
            return false;
        }
        let left = u16_le(bytes, offset).unwrap_or(0);
        let top = u16_le(bytes, offset + 2).unwrap_or(0);
        let width = u16_le(bytes, offset + 4).unwrap_or(0);
        let height = u16_le(bytes, offset + 6).unwrap_or(0);
        if width < 1 || height < 1 || left + width > canvas_width || top + height > canvas_height {
            return false;
        }
        let image_packed = bytes[offset + 8];
        offset += 9;
        if image_packed & 0x80 != 0 {
            offset += 3 * 2usize.pow(u32::from(image_packed & 0x07) + 1);
        }
        if offset >= bytes.len() {
            return false;
        }
        offset += 1;
        offset = match skip_gif_sub_blocks(bytes, offset) {
            Some(next) => next,
            None => return false,
        };
    }
    false
}

fn has_valid_png_structure(bytes: &[u8]) -> bool {
    let mut offset = 8usize;
    let mut saw_header = false;
    let mut saw_data = false;
    while offset + 12 <= bytes.len() {
        let Some(length) = u32_be(bytes, offset).and_then(|length| usize::try_from(length).ok()) else { return false };
        let Some(end) = (offset + 12).checked_add(length) else { return false };
        if end > bytes.len() {
            return false;
        }
        let kind = &bytes[offset + 4..offset + 8];
        if kind == b"acTL" || kind == b"fcTL" || kind == b"fdAT" {
            return false;
        }
        if !saw_header {
            if kind != b"IHDR" || length != 13 {
                return false;
            }
            saw_header = true;
        } else if kind == b"IHDR" {
            return false;
        }
        if kind == b"IDAT" {
            saw_data = true;
        }
        if kind == b"IEND" {
            return length == 0 && saw_data && end == bytes.len();
        }
        offset = end;
    }
    false
}

fn webp_chunk_dimensions(bytes: &[u8], kind: &[u8], payload: usize, length: usize) -> Option<(u64, u64)> {
    if kind == b"VP8L" && length >= 5 && bytes.get(payload) == Some(&0x2f) {
        let packed = u32_le(bytes, payload + 1)?;
        return Some(((packed & 0x3fff) + 1, ((packed >> 14) & 0x3fff) + 1));
    }
    if kind == b"VP8 "
        && length >= 10
        && bytes.get(payload + 3) == Some(&0x9d)
        && bytes.get(payload + 4) == Some(&0x01)
        && bytes.get(payload + 5) == Some(&0x2a)
    {
        return Some((u16_le(bytes, payload + 6)? & 0x3fff, u16_le(bytes, payload + 8)? & 0x3fff));
    }
    None
}

fn inspect_webp(bytes: &[u8]) -> Option<(u64, u64)> {
    if bytes.len() < 20
        || &bytes[0..4] != b"RIFF"
        || &bytes[8..12] != b"WEBP"
        || u32_le(bytes, 4)? + 8 != bytes.len() as u64
    {
        return None;
    }
    let mut offset = 12usize;
    let mut canvas: Option<(u64, u64)> = None;
    let mut image: Option<(u64, u64)> = None;
    while offset + 8 <= bytes.len() {
        let kind = &bytes[offset..offset + 4];
        let length = usize::try_from(u32_le(bytes, offset + 4)?).ok()?;
        let payload = offset + 8;
        let end = payload.checked_add(length)?;
        let padded = end + (length & 1);
        if end > bytes.len() || padded > bytes.len() {
            return None;
        }
        if kind == b"ANIM" || kind == b"ANMF" {
            return None;
        }
        if kind == b"VP8X" {
            if canvas.is_some() || length != 10 || bytes[payload] & 0x02 != 0 {
                return None;
            }
            canvas = Some((u24_le(bytes, payload + 4)? + 1, u24_le(bytes, payload + 7)? + 1));
        }
        if kind == b"VP8 " || kind == b"VP8L" {
            if image.is_some() {
                return None;
            }
            image = Some(webp_chunk_dimensions(bytes, kind, payload, length)?);
        }
        offset = padded;
    }
    let image = image?;
    if offset != bytes.len() {
        return None;
    }
    if let Some(canvas) = canvas
        && canvas != image
    {
        return None;
    }
    Some(canvas.unwrap_or(image))
}

fn jpeg_dimensions(bytes: &[u8]) -> Option<(u64, u64)> {
    if bytes.len() < 4 || bytes[0] != 0xff || bytes[1] != 0xd8 {
        return None;
    }
    let mut offset = 2usize;
    while offset + 3 < bytes.len() {
        if bytes[offset] != 0xff {
            offset += 1;
            continue;
        }
        while offset < bytes.len() && bytes[offset] == 0xff {
            offset += 1;
        }
        let marker = *bytes.get(offset)?;
        offset += 1;
        if marker == 0xd9 || marker == 0xda {
            break;
        }
        if marker == 0x01 || (0xd0..=0xd7).contains(&marker) {
            continue;
        }
        if offset + 1 >= bytes.len() {
            break;
        }
        let segment = usize::try_from(u16_be(bytes, offset)?).ok()?;
        if segment < 2 || offset + segment > bytes.len() {
            break;
        }
        let start_of_frame = (0xc0..=0xcf).contains(&marker) && ![0xc4, 0xc8, 0xcc].contains(&marker);
        if start_of_frame && segment >= 7 {
            return Some((u16_be(bytes, offset + 5)?, u16_be(bytes, offset + 3)?));
        }
        offset += segment;
    }
    None
}

/// `displayImageDimensions`.
pub fn display_image_dimensions(bytes: &[u8], mime_type: &str) -> Option<(u64, u64)> {
    if mime_type == "image/png" && bytes.len() >= 24 {
        return Some((u32_be(bytes, 16)?, u32_be(bytes, 20)?));
    }
    if mime_type == "image/jpeg" {
        return jpeg_dimensions(bytes);
    }
    if mime_type == "image/gif" && bytes.len() >= 10 {
        return Some((u16_le(bytes, 6)?, u16_le(bytes, 8)?));
    }
    if mime_type == "image/bmp" && bytes.len() >= 26 {
        if u32_le(bytes, 14)? == 12 {
            return Some((u16_le(bytes, 18)?, u16_le(bytes, 20)?));
        }
        return Some((i32_le(bytes, 18)?.unsigned_abs(), i32_le(bytes, 22)?.unsigned_abs()));
    }
    if mime_type == "image/webp" && bytes.len() >= 20 {
        return inspect_webp(bytes);
    }
    None
}

fn has_valid_raster_structure(bytes: &[u8], mime_type: &str) -> bool {
    match mime_type {
        "image/png" => has_valid_png_structure(bytes),
        "image/jpeg" => bytes.len() >= 4 && bytes.ends_with(&[0xff, 0xd9]),
        "image/gif" => is_single_frame_gif(bytes),
        "image/webp" => inspect_webp(bytes).is_some(),
        "image/bmp" => {
            bytes.len() >= 26
                && u32_le(bytes, 2) == Some(bytes.len() as u64)
                && u32_le(bytes, 10).is_some_and(|offset| offset < bytes.len() as u64)
        }
        _ => false,
    }
}

/// `validateDisplayImageDimensions`: the decoded size, or the user-facing message.
pub fn validate_display_image_dimensions(bytes: &[u8], mime_type: &str, name: &str) -> Result<(u64, u64), String> {
    if !DISPLAY_IMAGE_MIME_TYPES.contains(&mime_type) {
        return Err(format!("{name} uses an image format Aiden cannot display inline yet."));
    }
    let dimensions = display_image_dimensions(bytes, mime_type);
    if dimensions.is_none_or(|(width, height)| width < 1 || height < 1) || !has_valid_raster_structure(bytes, mime_type)
    {
        return Err(format!("{name} is malformed or has unsupported image data."));
    }
    let (width, height) = dimensions.unwrap_or((0, 0));
    if width > MAX_DISPLAY_IMAGE_DIMENSION
        || height > MAX_DISPLAY_IMAGE_DIMENSION
        || width.saturating_mul(height) > MAX_DISPLAY_IMAGE_PIXELS
    {
        return Err(format!(
            "{name} is too large to decode safely (max {} pixels).",
            format_en_us(MAX_DISPLAY_IMAGE_PIXELS)
        ));
    }
    Ok((width, height))
}

fn format_en_us(number: u64) -> String {
    let digits = number.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, ch) in digits.chars().rev().enumerate() {
        if index > 0 && index % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

/// A stored image attachment (`ChatImageArtifactV1["attachment"]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatImageAttachment {
    /// Attachment id.
    pub id: String,
    /// File name.
    pub name: String,
    /// Media type.
    pub mime_type: String,
    /// Byte size.
    pub size: u64,
    /// Base64 of the bytes.
    pub data: String,
}

impl ChatImageAttachment {
    /// The stored attachment as JSON, key order as TS writes it.
    pub fn to_value(&self) -> Value {
        Value::Object(Object::from_iter([
            ("id".to_owned(), Value::from(self.id.as_str())),
            ("name".to_owned(), Value::from(self.name.as_str())),
            ("mimeType".to_owned(), Value::from(self.mime_type.as_str())),
            ("kind".to_owned(), Value::from("image")),
            ("size".to_owned(), Value::from(self.size as f64)),
            ("data".to_owned(), Value::from(self.data.as_str())),
        ]))
    }

    /// Decoded bytes.
    pub fn bytes(&self) -> Option<Vec<u8>> {
        base64::engine::general_purpose::STANDARD.decode(&self.data).ok()
    }
}

/// A chat image artifact (`ChatImageArtifactV1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatImageArtifact {
    /// The attachment.
    pub attachment: ChatImageAttachment,
}

impl ChatImageArtifact {
    /// The artifact as JSON.
    pub fn to_value(&self) -> Value {
        Value::Object(Object::from_iter([
            ("version".to_owned(), Value::from(1.0)),
            ("kind".to_owned(), Value::from("image")),
            ("attachment".to_owned(), self.attachment.to_value()),
        ]))
    }
}

fn parse_image_attachment(value: &Value) -> Option<ChatImageAttachment> {
    if !value.is_object() || !has_exact_keys(value, &["id", "name", "mimeType", "kind", "size", "data"], &[]) {
        return None;
    }
    let id = string_field(value, "id")?;
    let name = string_field(value, "name")?;
    let mime_type = string_field(value, "mimeType")?;
    let data = string_field(value, "data")?;
    let size = number_field(value, "size")?;
    if id.is_empty()
        || id.chars().count() > MAX_ARTIFACT_ID_CHARS
        || name.is_empty()
        || name.chars().count() > MAX_ARTIFACT_NAME_CHARS
        || string_field(value, "kind") != Some("image")
        || !is_canonical_raster_image_mime_type(mime_type)
        || !size.is_finite()
        || size.fract() != 0.0
        || !(1.0..=MAX_INLINE_IMAGE_BYTES as f64).contains(&size)
        || decoded_base64_bytes(data).map(|decoded| decoded as f64) != Some(size)
    {
        return None;
    }
    Some(ChatImageAttachment {
        id: id.to_owned(),
        name: name.to_owned(),
        mime_type: mime_type.to_owned(),
        size: size as u64,
        data: data.to_owned(),
    })
}

/// `parseChatImageArtifactV1`.
pub fn parse_chat_image_artifact_v1(value: &Value) -> Option<ChatImageArtifact> {
    if !value.is_object() || !has_exact_keys(value, &["version", "kind", "attachment"], &[]) {
        return None;
    }
    if number_field(value, "version") != Some(CHAT_ARTIFACT_VERSION) || string_field(value, "kind") != Some("image") {
        return None;
    }
    let attachment = parse_image_attachment(value.get("attachment")?)?;
    Some(ChatImageArtifact { attachment })
}

/// `displayedAssistantHtmlUsage`: bytes and number of the HTML visuals in the chat's replies.
pub fn displayed_assistant_html_usage(messages: &[Value]) -> (u64, usize) {
    let sizes = messages
        .iter()
        .filter(|message| string_field(message, "role") == Some("assistant"))
        .filter_map(|message| message.get("htmlArtifacts").and_then(Value::as_array))
        .flatten()
        .filter_map(|artifact| number_field(artifact, "size"))
        .filter(|size| size.fract() == 0.0 && (1.0..=MAX_SAFE_INTEGER as f64).contains(size));
    sizes.fold((0, 0), |(bytes, count), size| ((bytes + size as u64).min(MAX_SAFE_INTEGER), count + 1))
}

/// `displayedAssistantUiCount`: the native visuals in the chat's replies.
pub fn displayed_assistant_ui_count(messages: &[Value]) -> usize {
    messages
        .iter()
        .filter(|message| string_field(message, "role") == Some("assistant"))
        .filter_map(|message| message.get("uiVisuals").and_then(Value::as_array))
        .map(Vec::len)
        .sum()
}

/// `displayedAssistantImageUsage`.
pub fn displayed_assistant_image_usage(messages: &[Value]) -> (u64, u64, u64) {
    let mut bytes = 0u64;
    let mut count = 0u64;
    let mut pixels = 0u64;
    for message in messages {
        if string_field(message, "role") != Some("assistant") {
            continue;
        }
        let Some(attachments) = message.get("attachments").and_then(Value::as_array) else { continue };
        for attachment in attachments {
            if string_field(attachment, "kind") != Some("image") {
                continue;
            }
            let Some(size) = number_field(attachment, "size") else { continue };
            let Some(id) = string_field(attachment, "id") else { continue };
            if !size.is_finite()
                || size.fract() != 0.0
                || size < 1.0
                || aiden_generation_core::messages::is_visual_snapshot_attachment_id(id)
            {
                continue;
            }
            bytes = bytes.saturating_add(size as u64).min(MAX_SAFE_INTEGER);
            count += 1;
            let mut decoded_pixels = MAX_DISPLAY_IMAGE_PIXELS;
            if let (Some(data), Some(mime_type)) =
                (string_field(attachment, "data"), string_field(attachment, "mimeType"))
                && let Ok(raw) = base64::engine::general_purpose::STANDARD.decode(data)
                && let Some((width, height)) = display_image_dimensions(&raw, mime_type)
            {
                let measured = width.saturating_mul(height);
                decoded_pixels = measured.min(MAX_DISPLAY_IMAGE_PIXELS_PER_CHAT);
            }
            pixels = (pixels + decoded_pixels).min(MAX_DISPLAY_IMAGE_PIXELS_PER_CHAT);
        }
    }
    (bytes, count, pixels)
}

/// The deduplicated attachment ids of one chat's stored messages.
pub fn stored_attachment_ids(messages: &[Value]) -> HashSet<String> {
    let mut ids = HashSet::new();
    for message in messages {
        if let Some(attachments) = message.get("attachments").and_then(Value::as_array) {
            for attachment in attachments {
                if let Some(id) = string_field(attachment, "id") {
                    ids.insert(id.to_owned());
                }
            }
        }
    }
    ids
}

/// `ChatArtifactV1`: union of image and HTML chat artifacts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatArtifactV1 {
    Image(ChatImageArtifact),
    Html(crate::generative_ui_store::ChatHtmlArtifact),
}

impl ChatArtifactV1 {
    pub fn to_value(&self) -> Value {
        match self {
            Self::Image(img) => img.to_value(),
            Self::Html(html) => html.to_value(),
        }
    }
}

/// `parseChatArtifactV1`: fail-closed parser accepting image or HTML v1 artifacts.
pub fn parse_chat_artifact_v1(value: &Value) -> Option<ChatArtifactV1> {
    if !value.is_object() {
        return None;
    }
    if string_field(value, "kind") == Some("html") {
        crate::generative_ui_store::parse_chat_html_artifact_v1(value).map(ChatArtifactV1::Html)
    } else {
        parse_chat_image_artifact_v1(value).map(ChatArtifactV1::Image)
    }
}

/// `ChatArtifactEventV1`: live generation artifact event envelope.
#[derive(Debug, Clone, PartialEq)]
pub enum ChatArtifactEventV1 {
    Present { artifact: ChatArtifactV1, tool_call_id: Option<String>, src: Option<String>, layout: Option<String> },
    Reset,
    Draft { tool_call_id: String, title: Option<String>, src: String, layout: Option<String> },
    DraftEnd { tool_call_id: String },
    Ui { visual: aiden_genui_core::aiden_ui::types::ChatUiVisualV1 },
    UiDraft { tool_call_id: String, visual: aiden_genui_core::aiden_ui::types::ChatUiVisualV1 },
}

impl ChatArtifactEventV1 {
    pub fn to_value(&self) -> Value {
        let mut obj = Object::new();
        obj.insert("version", Value::from(CHAT_ARTIFACT_VERSION));
        match self {
            Self::Reset => {
                obj.insert("operation", Value::from("reset"));
            }
            Self::Present { artifact, tool_call_id, src, layout } => {
                obj.insert("operation", Value::from("present"));
                obj.insert("artifact", artifact.to_value());
                if let Some(id) = tool_call_id {
                    obj.insert("toolCallId", Value::from(id.as_str()));
                }
                if let Some(s) = src {
                    obj.insert("src", Value::from(s.as_str()));
                }
                if let Some(l) = layout {
                    obj.insert("layout", Value::from(l.as_str()));
                }
            }
            Self::Draft { tool_call_id, title, src, layout } => {
                obj.insert("operation", Value::from("draft"));
                obj.insert("toolCallId", Value::from(tool_call_id.as_str()));
                if let Some(t) = title {
                    obj.insert("title", Value::from(t.as_str()));
                }
                obj.insert("src", Value::from(src.as_str()));
                if let Some(l) = layout {
                    obj.insert("layout", Value::from(l.as_str()));
                }
            }
            Self::DraftEnd { tool_call_id } => {
                obj.insert("operation", Value::from("draft_end"));
                obj.insert("toolCallId", Value::from(tool_call_id.as_str()));
            }
            Self::Ui { visual } => {
                obj.insert("operation", Value::from("ui"));
                obj.insert("visual", visual.to_aiden_value());
            }
            Self::UiDraft { tool_call_id, visual } => {
                obj.insert("operation", Value::from("ui_draft"));
                obj.insert("toolCallId", Value::from(tool_call_id.as_str()));
                obj.insert("visual", visual.to_aiden_value());
            }
        }
        Value::Object(obj)
    }
}

fn is_tool_call_id(value: Option<&Value>) -> Option<String> {
    let s = value.and_then(Value::as_str)?;
    if s.is_empty() || s.encode_utf16().count() > MAX_ARTIFACT_ID_CHARS {
        return None;
    }
    Some(s.to_owned())
}

/// `parseChatArtifactEventV1`.
pub fn parse_chat_artifact_event_v1(value: &Value) -> Option<ChatArtifactEventV1> {
    let obj = value.as_object()?;
    if number_field(value, "version") != Some(CHAT_ARTIFACT_VERSION) {
        return None;
    }
    match string_field(value, "operation")? {
        "reset" => {
            if has_exact_keys(value, &["version", "operation"], &[]) {
                Some(ChatArtifactEventV1::Reset)
            } else {
                None
            }
        }
        "ui" => {
            if !has_exact_keys(value, &["version", "operation", "visual"], &[]) {
                return None;
            }
            let visual = aiden_genui_core::aiden_ui::visual::parse_chat_ui_visual_v1(obj.get("visual")?)?;
            Some(ChatArtifactEventV1::Ui { visual })
        }
        "ui_draft" => {
            if !has_exact_keys(value, &["version", "operation", "toolCallId", "visual"], &[]) {
                return None;
            }
            let tool_call_id = is_tool_call_id(obj.get("toolCallId"))?;
            let visual = aiden_genui_core::aiden_ui::visual::parse_chat_ui_visual_v1(obj.get("visual")?)?;
            Some(ChatArtifactEventV1::UiDraft { tool_call_id, visual })
        }
        "draft_end" => {
            if !has_exact_keys(value, &["version", "operation", "toolCallId"], &[]) {
                return None;
            }
            let tool_call_id = is_tool_call_id(obj.get("toolCallId"))?;
            Some(ChatArtifactEventV1::DraftEnd { tool_call_id })
        }
        "draft" => {
            if !has_exact_keys(value, &["version", "operation", "toolCallId", "src"], &["title", "layout"]) {
                return None;
            }
            let tool_call_id = is_tool_call_id(obj.get("toolCallId"))?;
            let src = string_field(value, "src")?;
            aiden_genui_core::generative_ui::generative_ui_preview_token_from_url(src)?;
            let title = if let Some(tv) = obj.get("title") {
                let ts = tv.as_str()?;
                if !aiden_genui_core::generative_ui::is_html_artifact_title(ts) {
                    return None;
                }
                Some(ts.to_owned())
            } else {
                None
            };
            let layout = (string_field(value, "layout") == Some("wide")).then(|| "wide".to_owned());
            Some(ChatArtifactEventV1::Draft { tool_call_id, title, src: src.to_owned(), layout })
        }
        "present" => {
            if !has_exact_keys(value, &["version", "operation", "artifact"], &["toolCallId", "src", "layout"]) {
                return None;
            }
            let tool_call_id = match obj.get("toolCallId") {
                None => None,
                Some(v) => Some(is_tool_call_id(Some(v))?),
            };
            let src = match obj.get("src") {
                None => None,
                Some(v) => {
                    let s = v.as_str()?;
                    aiden_genui_core::generative_ui::generative_ui_preview_token_from_url(s)?;
                    Some(s.to_owned())
                }
            };
            let artifact = parse_chat_artifact_v1(obj.get("artifact")?)?;
            let layout = (string_field(value, "layout") == Some("wide")).then(|| "wide".to_owned());
            Some(ChatArtifactEventV1::Present { artifact, tool_call_id, src, layout })
        }
        _ => None,
    }
}

/// `selectedHtmlArtifactMediaIds(messages, cut)` (`main/services/chat-copy-artifacts.ts`):
/// collects the HTML artifact `mediaId`s copied by a clone or fork in one bounded pass.
pub fn selected_html_artifact_media_ids(messages: &[Value], cut: Option<(&str, &str)>) -> Result<Vec<String>, String> {
    let mut media_ids = Vec::new();
    let mut found_boundary = cut.is_none();

    for message in messages {
        let msg_id = string_field(message, "id");
        let role = string_field(message, "role");
        if let Some((cut_id, "before")) = cut
            && msg_id == Some(cut_id)
            && role == Some("user")
        {
            found_boundary = true;
            break;
        }
        if let Some(artifacts) = message.get("htmlArtifacts").and_then(Value::as_array) {
            for artifact in artifacts {
                if let Some(media_id) = string_field(artifact, "mediaId") {
                    media_ids.push(media_id.to_owned());
                }
            }
        }
        if let Some((cut_id, "after")) = cut
            && msg_id == Some(cut_id)
            && role == Some("assistant")
        {
            found_boundary = true;
            break;
        }
    }

    if !found_boundary {
        return Err(match cut {
            Some((_, "before")) => "The selected message is no longer in this chat.".to_owned(),
            _ => "The selected fork point is not a completed assistant turn.".to_owned(),
        });
    }
    Ok(media_ids)
}
