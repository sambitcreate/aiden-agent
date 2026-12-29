//! Renderer projection, export and the `aiden-attachment://image` link
//! (`main/services/visible-chat-projection.ts`, `chat-export.ts`,
//! `chat-attachment-request-handler.ts`).
//!
//! The window never receives stored image bytes with a chat: a stored image crosses over as a
//! private link whose handler reads one file, revalidates by hash and never echoes a path.

use std::collections::HashMap;

use aiden_json::{Object, Value};

/// `CHAT_ATTACHMENT_SCHEME`.
pub const CHAT_ATTACHMENT_SCHEME: &str = "aiden-attachment";
const IMAGE_HOST: &str = "image";

/// `chatImageUrl(chatId, sha256)`.
pub fn chat_image_url(chat_id: &str, sha256: &str) -> String {
    format!("{CHAT_ATTACHMENT_SCHEME}://{IMAGE_HOST}/{}/{}", encode_uri_component(chat_id), sha256)
}

/// `encodeURIComponent`: percent-encode everything but `A-Za-z0-9-_.!~*'()`.
fn encode_uri_component(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        let safe = byte.is_ascii_alphanumeric()
            || matches!(byte, b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')');
        if safe {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn is_safe_chat_id(id: &str) -> bool {
    (1..=160).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b".:_-".contains(&b))
}

/// `parseChatImageUrl(url)`: the chat and hash of an exact image link.
pub fn parse_chat_image_url(url: &str) -> Option<(String, String)> {
    let rest = url.strip_prefix(&format!("{CHAT_ATTACHMENT_SCHEME}://"))?;
    let (authority, path) = rest.split_once('/')?;
    if authority != IMAGE_HOST {
        return None;
    }
    if path.contains('?') || path.contains('#') {
        return None;
    }
    let segments: Vec<&str> = path.split('/').collect();
    if segments.len() != 2 {
        return None;
    }
    let chat_id = percent_decode(segments[0])?;
    let sha256 = segments[1];
    if !is_safe_chat_id(&chat_id) || !crate::images::is_image_sha256(sha256) {
        return None;
    }
    Some((chat_id, sha256.to_owned()))
}

fn percent_decode(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hex = bytes.get(index + 1..index + 3)?;
            let text = std::str::from_utf8(hex).ok()?;
            out.push(u8::from_str_radix(text, 16).ok()?);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// The stored hash of an image attachment: `sha256`, or the hash of its inline bytes when the
/// caller knows the attachment came from the store (`stored`).
fn stored_hash(message: &Object, attachment: &Object, stored: &HashMap<(String, String), String>) -> Option<String> {
    if let Some(sha256) = attachment.get("sha256").and_then(Value::as_str) {
        return Some(sha256.to_owned());
    }
    let message_id = message.get("id").and_then(Value::as_str)?;
    let attachment_id = attachment.get("id").and_then(Value::as_str)?;
    stored.get(&(message_id.to_owned(), attachment_id.to_owned())).cloned()
}

fn attachments_for_renderer(
    chat_id: &str,
    message: &Object,
    stored: &HashMap<(String, String), String>,
) -> Option<Vec<Value>> {
    let attachments = message.get("attachments")?.as_array()?;
    let has_stored_image = attachments.iter().filter_map(Value::as_object).any(|attachment| {
        attachment.get("kind").and_then(Value::as_str) == Some("image")
            && stored_hash(message, attachment, stored).is_some()
    });
    if !has_stored_image {
        return Some(attachments.clone());
    }
    Some(
        attachments
            .iter()
            .filter_map(|value| {
                let attachment = value.as_object()?;
                if attachment.get("kind").and_then(Value::as_str) != Some("image") {
                    return Some(value.clone());
                }
                let Some(sha256) = stored_hash(message, attachment, stored) else { return Some(value.clone()) };
                let mut reference = attachment.clone();
                let data = reference.remove("data");
                if reference.get("width").is_none()
                    && reference.get("height").is_none()
                    && let Some(data) = data.as_ref().and_then(Value::as_str)
                    && let Some(mime) = reference.get("mimeType").and_then(Value::as_str)
                    && let Some((width, height)) = crate::image_dimensions::image_pixel_size(mime, data)
                {
                    reference.insert("width", f64::from(width).into());
                    reference.insert("height", f64::from(height).into());
                }
                reference.insert("sha256", sha256.clone().into());
                reference.insert("url", chat_image_url(chat_id, &sha256).into());
                Some(Value::Object(reference))
            })
            .collect(),
    )
}

fn provider_failure_for_renderer(value: Option<&Value>) -> Value {
    match aiden_shared::provider_failure::parse_provider_failure_v1(value) {
        Some(failure) => failure.to_value(),
        None => Value::Null,
    }
}

/// Strip private provider protocol and image bytes for a single message crossing into the renderer
/// (`messageForRenderer`).
pub fn message_for_renderer(chat_id: &str, message: &Object) -> Object {
    message_for_renderer_with(chat_id, message, &HashMap::new())
}

/// [`message_for_renderer`] with stored-image hashes of hydrated attachments.
pub fn message_for_renderer_with(
    chat_id: &str,
    message: &Object,
    stored: &HashMap<(String, String), String>,
) -> Object {
    let mut next = message.clone();
    next.remove("pi");
    if let Some(attachments) = attachments_for_renderer(chat_id, message, stored) {
        next.insert("attachments", Value::Array(attachments));
    }
    if message.get("role").and_then(Value::as_str) == Some("assistant") {
        let failure = provider_failure_for_renderer(message.get("providerFailure"));
        if failure == Value::Null {
            next.remove("providerFailure");
        } else {
            next.insert("providerFailure", failure);
        }
    }
    next
}

fn has_non_empty_array(message: &Object, key: &str) -> bool {
    message.get(key).and_then(Value::as_array).is_some_and(|a| !a.is_empty())
}

fn is_visible_assistant_message(message: &Object) -> bool {
    if message.get("role").and_then(Value::as_str) != Some("assistant") {
        return false;
    }
    message.get("content").and_then(Value::as_str).is_some_and(|s| !s.trim().is_empty())
        || message.get("providerFailure").is_some_and(|v| !matches!(v, Value::Null))
        || has_non_empty_array(message, "attachments")
        || has_non_empty_array(message, "htmlArtifacts")
        || has_non_empty_array(message, "uiVisuals")
        || aiden_shared::app_controls::parse_app_control_panels(message.get("appPanels")).is_some()
        || message.get("subagents").is_some_and(|v| !matches!(v, Value::Null))
        || message.get("timeline").is_some_and(|v| !matches!(v, Value::Null))
}

/// Project updated renderer-safe chat metadata from a persisted Chat without cloning its messages
/// (`chatMetaForRenderer`).
pub fn chat_meta_for_renderer(chat: &Object) -> Object {
    let messages = chat.get("messages").and_then(Value::as_array);
    let last_assistant = messages.and_then(|list| {
        list.iter().enumerate().rev().find_map(|(idx, val)| {
            let obj = val.as_object()?;
            is_visible_assistant_message(obj).then_some((idx, obj))
        })
    });
    let mut meta = Object::new();
    for key in ["id", "title", "workspaceId", "providerId", "model", "createdAt", "updatedAt"] {
        if let Some(v) = chat.get(key) {
            meta.insert(key, v.clone());
        }
    }
    for key in ["botId", "thinkingLevel"] {
        if let Some(v) = chat.get(key).filter(|v| v.as_str().is_some_and(|s| !s.is_empty())) {
            meta.insert(key, v.clone());
        }
    }
    for key in ["owner", "forkedFrom", "startedBy"] {
        if let Some(v) = chat.get(key).filter(|v| !matches!(v, Value::Null)) {
            meta.insert(key, v.clone());
        }
    }
    if chat.get("ephemeral") == Some(&Value::Bool(true)) {
        meta.insert("ephemeral", true.into());
    }
    if chat.get("designMode") == Some(&Value::Bool(true)) {
        meta.insert("designMode", true.into());
    }
    if let Some((idx, msg)) = last_assistant {
        if let Some(at) = msg.get("createdAt") {
            meta.insert("lastAssistantAt", at.clone());
        }
        meta.insert("lastAssistantSequence", (idx as f64).into());
        if let Some(id) = msg.get("id") {
            meta.insert("lastAssistantMessageId", id.clone());
        }
        let status = msg.get("timeline").and_then(|t| t.get("status")).and_then(Value::as_str);
        if aiden_shared::chat_row_state::is_failed_assistant_turn("assistant", msg.get("providerFailure"), status) {
            meta.insert("lastAssistantFailed", true.into());
        }
    }
    meta
}

/// Build a constant-size delta settlement payload for terminal `chat:done` / `chat:error` events
/// (`chatTurnSettlementForRenderer`).
pub fn chat_turn_settlement_for_renderer(
    chat: &Object,
    message: Option<&Object>,
    previous_summary_revision: Option<&str>,
) -> crate::settlement::ChatTurnSettlement {
    let chat_id = chat.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
    let meta = chat_meta_for_renderer(chat);
    let message_count = chat.get("messages").and_then(Value::as_array).map_or(0, Vec::len);
    crate::settlement::ChatTurnSettlement {
        chat_id: chat_id.clone(),
        message: message.map(|m| message_for_renderer(&chat_id, m)),
        meta,
        summary_revision: Some(crate::summary_revision::chat_summary_revision(chat)),
        previous_summary_revision: previous_summary_revision.map(str::to_owned),
        message_count,
    }
}

/// `chatForRenderer(chat)`: strip private provider protocol and image bytes.
pub fn chat_for_renderer(chat: &Object) -> Object {
    chat_for_renderer_with(chat, &HashMap::new())
}

/// `chatForRenderer` with the stored-image hashes of hydrated attachments.
pub fn chat_for_renderer_with(chat: &Object, stored: &HashMap<(String, String), String>) -> Object {
    let chat_id = chat.get("id").and_then(Value::as_str).unwrap_or_default();
    let mut visible = chat.clone();
    visible.remove("firstMessageCommit");
    let messages: Vec<Value> = chat
        .get("messages")
        .and_then(Value::as_array)
        .map(|messages| {
            messages
                .iter()
                .filter_map(|value| {
                    let message = value.as_object()?;
                    Some(Value::Object(message_for_renderer_with(chat_id, message, stored)))
                })
                .collect()
        })
        .unwrap_or_default();
    visible.insert("messages", Value::Array(messages));
    visible
}

/// `projectVisibleChatMessage`: the visible fields, or `None` for another role.
pub fn project_visible_chat_message(value: &Value) -> Option<Object> {
    project_visible_message(value)
}

fn project_visible_message(value: &Value) -> Option<Object> {
    let message = value.as_object()?;
    let role = message.get("role").and_then(Value::as_str)?;
    if role != "user" && role != "assistant" {
        return None;
    }
    let mut visible = message.clone();
    for key in ["pi", "timeline", "subagents", "reasoning", "turnStats", "turnCheckpoint", "hookBlocked"] {
        visible.remove(key);
    }
    if role == "user" {
        match aiden_shared::browser_element_grab::parse_grabbed_elements(
            visible.get("grabbedElements"),
            aiden_shared::browser_element_grab::GrabbedElementsParseMode::Stored,
        ) {
            Ok(Some(elements)) => {
                visible.insert("grabbedElements", Value::Array(elements.iter().map(|e| e.to_aiden_value()).collect()));
            }
            _ => {
                visible.remove("grabbedElements");
            }
        }
    } else {
        visible.remove("grabbedElements");
    }
    Some(visible)
}

/// `projectAidenChatExport(chat)`: the portable export, images inline and device references
/// stripped.
pub fn project_aiden_chat_export(chat: &Object) -> Result<Value, String> {
    let projected = chat_for_renderer(chat);
    let messages: Vec<Value> = projected
        .get("messages")
        .and_then(Value::as_array)
        .map(|messages| {
            messages
                .iter()
                .filter_map(project_visible_message)
                .map(|mut message| {
                    if message.contains_key("appPanels") || message.contains_key("appProposals") {
                        let content = crate::store::copy_message_content(&message);
                        message.insert("content", content.into());
                        message.remove("appPanels");
                        message.remove("appProposals");
                    }
                    if let Some(attachments) = message.get("attachments").and_then(Value::as_array) {
                        let portable: Vec<Value> = attachments
                            .iter()
                            .filter_map(|value| {
                                let attachment = value.as_object()?;
                                let kind = attachment.get("kind").and_then(Value::as_str);
                                if !matches!(kind, Some("image" | "document")) {
                                    return Some(value.clone());
                                }
                                let data = attachment.get("data")?.as_str()?;
                                let mut portable = Object::new();
                                for key in ["id", "name", "mimeType", "kind", "size"] {
                                    if let Some(v) = attachment.get(key) {
                                        portable.insert(key, v.clone());
                                    }
                                }
                                portable.insert("data", data.into());
                                Some(Value::Object(portable))
                            })
                            .collect();
                        if portable.is_empty() {
                            message.remove("attachments");
                        } else {
                            message.insert("attachments", Value::Array(portable));
                        }
                    }
                    let portable_ids: std::collections::HashSet<String> = message
                        .get("attachments")
                        .and_then(Value::as_array)
                        .map(|a| {
                            a.iter().filter_map(|v| v.get("id").and_then(Value::as_str).map(str::to_owned)).collect()
                        })
                        .unwrap_or_default();
                    if let Some(elements) = message.get_mut("grabbedElements").and_then(Value::as_array_mut) {
                        for element in elements.iter_mut() {
                            if let Some(thumbnail) = element.get("thumbnailAttachmentId").and_then(Value::as_str)
                                && !portable_ids.contains(thumbnail)
                                && let Some(object) = element.as_object_mut()
                            {
                                object.remove("thumbnailAttachmentId");
                            }
                        }
                    }
                    Value::Object(message)
                })
                .collect()
        })
        .unwrap_or_default();
    let mut chat_out = Object::new();
    for key in ["title", "workspaceId", "providerId", "model", "createdAt", "updatedAt"] {
        if let Some(value) = projected.get(key).filter(|v| **v != Value::Null) {
            chat_out.insert(key, (*value).clone());
        }
    }
    chat_out.insert("messages", Value::Array(messages));
    Ok(aiden_json::json!({ "schema": "aiden.chat.export", "version": 1, "chat": Value::Object(chat_out) }))
}

/// `isCanonicalRasterImageMimeType` (the link serves only these).
fn is_link_image_type(mime: &str) -> bool {
    crate::chat_artifacts::is_canonical_raster_image_mime_type(mime)
}

/// An `aiden-attachment://` request, decoupled from any HTTP stack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachmentRequest {
    /// `GET` or `HEAD`.
    pub method: String,
    /// The requested URL.
    pub url: String,
    /// `if-none-match`.
    pub if_none_match: Option<String>,
}

/// The answer: status, headers and bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachmentResponse {
    /// HTTP status.
    pub status: u16,
    /// Headers in order.
    pub headers: Vec<(String, String)>,
    /// Body (`HEAD` and failures carry none).
    pub body: Vec<u8>,
}

fn failure(status: u16) -> AttachmentResponse {
    let mut headers = Vec::new();
    if status != 304 {
        headers.push(("content-type".to_owned(), "text/plain; charset=utf-8".to_owned()));
        headers.push(("cache-control".to_owned(), "no-store".to_owned()));
    }
    AttachmentResponse { status, headers, body: Vec::new() }
}

/// `createChatAttachmentRequestHandler` over the chat store.
pub fn handle_chat_attachment_request(
    store: &crate::store::ChatStore,
    request: &AttachmentRequest,
) -> AttachmentResponse {
    if request.method != "GET" && request.method != "HEAD" {
        return failure(405);
    }
    let Some((chat_id, sha256)) = parse_chat_image_url(&request.url) else {
        return failure(404);
    };
    let Ok(Some(chat)) = store.get_with_image_references(&chat_id) else { return failure(404) };
    let Some((mime_type, size)) = find_stored_image(&chat, &sha256) else { return failure(404) };
    if !is_link_image_type(&mime_type) {
        return failure(404);
    }
    let etag = format!("\"{sha256}\"");
    let mut cache = vec![
        ("etag".to_owned(), etag.clone()),
        ("cache-control".to_owned(), "private, max-age=31536000, immutable".to_owned()),
    ];
    if request.if_none_match.as_deref() == Some(etag.as_str()) {
        return AttachmentResponse { status: 304, headers: cache, body: Vec::new() };
    }
    let Ok(Some(bytes)) = store.read_image(&sha256, size) else { return failure(404) };
    let mut headers = Vec::new();
    headers.append(&mut cache);
    headers.push(("content-type".to_owned(), mime_type));
    headers.push(("content-length".to_owned(), bytes.len().to_string()));
    headers.push(("content-disposition".to_owned(), "inline".to_owned()));
    headers.push(("x-content-type-options".to_owned(), "nosniff".to_owned()));
    AttachmentResponse { status: 200, headers, body: if request.method == "HEAD" { Vec::new() } else { bytes } }
}

fn find_stored_image(chat: &Object, sha256: &str) -> Option<(String, u64)> {
    for message in chat.get("messages")?.as_array()? {
        let Some(attachments) = message.get("attachments").and_then(Value::as_array) else { continue };
        for attachment in attachments.iter().filter_map(Value::as_object) {
            if attachment.get("kind").and_then(Value::as_str) != Some("image") {
                continue;
            }
            if attachment.get("sha256").and_then(Value::as_str) != Some(sha256) {
                continue;
            }
            let mime = attachment.get("mimeType").and_then(Value::as_str)?.to_owned();
            let size = attachment.get("size").and_then(Value::as_f64)?;
            if size < 0.0 || size.fract() != 0.0 {
                continue;
            }
            return Some((mime, size as u64));
        }
    }
    None
}
