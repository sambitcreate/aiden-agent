//! Remaining `main/services/chat-title-policy.ts` pieces plus
//! `main/services/chat-title-routing.ts`: output normalization, title prompts, renderer rename
//! refusal and the provider route for title generation.
//!
//! The seed and replacement predicates live in [`crate::contracts`].

use aiden_composer_core::draft_store::words_or_chips;
use aiden_json::{JsString, Object, Value};
use aiden_shared::js::{is_js_whitespace, trim};

use crate::contracts::{DEFAULT_CHAT_TITLE, chat_surface};

/// `MAX_CHAT_TITLE_LENGTH`.
pub use crate::contracts::MAX_CHAT_TITLE_LENGTH;

const CHAT_RENAME_ORIGINAL_BUDGET: usize = 3_500;
const CHAT_RENAME_RECENT_BUDGET: usize = 8_500;
const CHAT_RENAME_RECENT_MESSAGES: usize = 8;

/// `ChatTitleRoute`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatTitleRoute {
    /// The on-device Apple Foundation Models connection.
    AppleFoundationModels,
    /// The chat's own provider and model.
    ChatModel,
    /// The seeded title only.
    SeedOnly,
}

/// `resolveChatTitleRoute(providerId, foundationModelsStatus)`.
///
/// `foundation_models_status` is the status object the settings surface holds; its `state` is
/// `"ready"` only while the native connection can answer.
pub fn resolve_chat_title_route(provider_id: &str, foundation_models_status: Option<&Value>) -> ChatTitleRoute {
    if provider_id == "chat-model" {
        return ChatTitleRoute::ChatModel;
    }
    let ready = foundation_models_status
        .and_then(|status| status.get("state"))
        .and_then(Value::as_str)
        .is_some_and(|state| state == "ready");
    if ready {
        return ChatTitleRoute::AppleFoundationModels;
    }
    if provider_id == "automatic" { ChatTitleRoute::ChatModel } else { ChatTitleRoute::SeedOnly }
}

/// `assertRenameAllowedFromChat(chat, { rejectFeatureOwned })`.
pub fn assert_rename_allowed_from_chat(chat: &Object, reject_feature_owned: bool) -> Result<(), String> {
    if reject_feature_owned && chat_surface(chat) == "feature" {
        return Err("This conversation belongs to another Aiden feature and cannot be changed from chat.".to_owned());
    }
    Ok(())
}

/// `value.replace(/\s+/g, " ").trim()` with JavaScript's whitespace set.
fn compact(value: &str) -> String {
    let mut out = String::new();
    let mut gap = false;
    for c in value.chars() {
        if is_js_whitespace(c) {
            gap = true;
        } else {
            if gap && !out.is_empty() {
                out.push(' ');
            }
            gap = false;
            out.push(c);
        }
    }
    out
}

/// `truncate`: UTF-16 length, as JS strings measure, ending in `...`.
fn truncate(value: &str) -> String {
    let text = JsString::from(value);
    if text.utf16_len() <= MAX_CHAT_TITLE_LENGTH {
        return value.to_owned();
    }
    let units = text.to_utf16();
    let head = JsString::from_utf16(&units[..MAX_CHAT_TITLE_LENGTH - 3]);
    format!("{}...", trim(head.as_str()))
}

/// `truncateUtf8`.
fn truncate_utf8(value: &str, maximum_bytes: usize) -> String {
    if maximum_bytes == 0 {
        return String::new();
    }
    if value.len() <= maximum_bytes {
        return value.to_owned();
    }
    let suffix = "\u{2026}";
    let suffix_bytes = suffix.len();
    if maximum_bytes < suffix_bytes {
        return String::new();
    }
    let content_budget = maximum_bytes - suffix_bytes;
    let mut bytes = 0;
    let mut result = String::new();
    for character in value.chars() {
        let size = character.len_utf8();
        if bytes + size > content_budget {
            break;
        }
        result.push(character);
        bytes += size;
    }
    format!("{}{suffix}", trim(&result))
}

/// `isHookBlockedPrompt`.
fn is_hook_blocked_prompt(message: &Object) -> bool {
    message.get("role").and_then(Value::as_str) == Some("user")
        && crate::message_fields::parse_hook_blocked_prompt(message.get("hookBlocked")).is_some()
}

/// `isGrabbedElementThumbnail` for an attachment.
fn is_grabbed_element_thumbnail(attachment: &Value) -> bool {
    attachment.get("id").and_then(Value::as_str).is_some_and(|id| id.starts_with("grab-thumb_"))
}

/// `withoutGrabbedElementThumbnails(attachments)`.
fn without_grabbed_element_thumbnails(attachments: &[Value]) -> Vec<&Value> {
    attachments.iter().filter(|attachment| !is_grabbed_element_thumbnail(attachment)).collect()
}

/// `titleMessageExcerpt(message)`.
fn title_message_excerpt(message: &Object) -> String {
    let label = if message.get("role").and_then(Value::as_str) == Some("assistant") { "Assistant" } else { "User" };
    let content = message.get("content").and_then(Value::as_str).unwrap_or_default();
    // What the person wrote, and not how a quote is framed for the model.
    let content = compact(&if label == "User" { words_or_chips(content) } else { content.into() });
    let grabbed = message
        .get("grabbedElements")
        .and_then(Value::as_array)
        .map(|elements| {
            elements
                .iter()
                .map(|element| {
                    let label = compact(element.get("label").and_then(Value::as_str).unwrap_or_default());
                    format!("Element: {}", if label.is_empty() { "Element" } else { &label })
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let attachments = message
        .get("attachments")
        .and_then(Value::as_array)
        .map(|attachments| without_grabbed_element_thumbnails(attachments))
        .unwrap_or_default()
        .into_iter()
        .map(|attachment| {
            let prefix = if attachment.get("kind").and_then(Value::as_str) == Some("image") { "Image" } else { "File" };
            let name = compact(attachment.get("name").and_then(Value::as_str).unwrap_or_default());
            format!("{prefix}: {name}")
        })
        .collect::<Vec<_>>();
    let body = [content]
        .into_iter()
        .chain(grabbed)
        .chain(attachments)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" | ");
    if body.is_empty() { String::new() } else { format!("{label}: {body}") }
}

/// `titleFromJson`.
fn title_from_json(value: &str) -> Option<String> {
    if !trim_start(value).starts_with('{') {
        return None;
    }
    let parsed: Value = serde_json::from_str(value).ok()?;
    parsed.get("title").and_then(Value::as_str).map(str::to_owned)
}

fn trim_start(value: &str) -> &str {
    value.trim_start_matches(is_js_whitespace)
}

fn trim_end(value: &str) -> &str {
    value.trim_end_matches(is_js_whitespace)
}

/// Lowercase a prefix without allocating a lowercase copy of the whole string.
fn starts_with_ignore_case(value: &str, prefix: &str) -> bool {
    value.get(..prefix.len()).is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

fn strip_prefix_ignore_case<'a>(value: &'a str, prefix: &str) -> Option<&'a str> {
    if starts_with_ignore_case(value, prefix) { Some(&value[prefix.len()..]) } else { None }
}

/// `sanitizeGeneratedChatTitle(raw)`.
pub fn sanitize_generated_chat_title(raw: &str) -> Option<String> {
    let trimmed = trim(raw);
    // `^```(?:json|text)?\s*`
    let unfenced = if let Some(rest) = trimmed.strip_prefix("```") {
        let rest =
            strip_prefix_ignore_case(rest, "json").or_else(|| strip_prefix_ignore_case(rest, "text")).unwrap_or(rest);
        trim_start(rest)
    } else {
        trimmed
    };
    // `\s*```$`
    let unfenced = match unfenced.strip_suffix("```") {
        Some(head) => trim_end(head),
        None => unfenced,
    };
    let unfenced = trim(unfenced);
    let candidate = title_from_json(unfenced).unwrap_or_else(|| unfenced.to_owned());
    let first_line = candidate.split('\n').next().unwrap_or_default();
    let first_line = trim(first_line.strip_suffix('\r').unwrap_or(first_line));
    if first_line.is_empty() {
        return None;
    }

    let mut line = first_line;
    // `^[-*#]+\s*`
    let without_bullets = line.trim_start_matches(['-', '*', '#']);
    if without_bullets.len() != line.len() {
        line = trim_start(without_bullets);
    }
    // `^(?:chat|thread)?\s*title\s*:\s*` (case-insensitive)
    for prefix in ["chat", "thread"] {
        if starts_with_ignore_case(line, prefix) {
            let rest = trim_start(&line[prefix.len()..]);
            if starts_with_ignore_case(rest, "title") {
                let rest = trim_start(&rest["title".len()..]);
                if let Some(rest) = rest.strip_prefix(':') {
                    line = trim_start(rest);
                    break;
                }
            }
        }
    }
    if starts_with_ignore_case(line, "title") {
        let rest = trim_start(&line["title".len()..]);
        if let Some(rest) = rest.strip_prefix(':') {
            line = trim_start(rest);
        }
    }
    // `^[\s'"`]+|[\s'"`]+$`
    let line = line.trim_matches(|c: char| is_js_whitespace(c) || matches!(c, '\'' | '"' | '`'));
    // `[.!?;:]+$`
    let line = line.trim_end_matches(['.', '!', '?', ';', ':']);
    let normalized = compact(line);
    if normalized.is_empty() { None } else { Some(truncate(&normalized)) }
}

/// The metadata a title prompt can be built from.
#[derive(Debug, Clone, Copy, Default)]
pub struct TitlePromptInput<'a> {
    /// The first user message's text.
    pub content: &'a str,
    /// The message's attachments.
    pub attachments: Option<&'a [Value]>,
    /// The message's grabbed page or app elements.
    pub grabbed_elements: Option<&'a [Value]>,
}

/// `buildChatTitlePrompt(input)`.
pub fn build_chat_title_prompt(input: TitlePromptInput<'_>) -> String {
    let grabbed_lines = input
        .grabbed_elements
        .unwrap_or_default()
        .iter()
        .map(|element| {
            let label = compact(element.get("label").and_then(Value::as_str).unwrap_or_default());
            format!("- Element: {}", if label.is_empty() { "Element" } else { &label })
        })
        .collect::<Vec<_>>();
    let attachment_lines = without_grabbed_element_thumbnails(input.attachments.unwrap_or_default())
        .into_iter()
        .map(|attachment| {
            let name = attachment.get("name").and_then(Value::as_str).unwrap_or_default();
            let mime = attachment.get("mimeType").and_then(Value::as_str).unwrap_or_default();
            let size = attachment.get("size").and_then(Value::as_f64).unwrap_or_default();
            format!("- {name} ({mime}, {size} bytes)")
        })
        .collect::<Vec<_>>();
    let mut metadata_lines = grabbed_lines;
    metadata_lines.extend(attachment_lines);
    let content = JsString::from(input.content);
    let content = if content.utf16_len() > 8_000 {
        String::from_utf16_lossy(&content.to_utf16()[..8_000])
    } else {
        content.into_string()
    };
    let mut lines = vec![
        "Write a concise title for this coding conversation.".to_owned(),
        "Return only the title, with no JSON, Markdown, quotes, or prefix.".to_owned(),
        "Rules:".to_owned(),
        "- Summarize the user's request instead of repeating it verbatim.".to_owned(),
        "- Keep it short and specific, ideally 3-8 words.".to_owned(),
        "- Do not end with punctuation.".to_owned(),
        "- If an image is attached, use it as primary context for visual or UI issues.".to_owned(),
        String::new(),
        "User message:".to_owned(),
        content,
    ];
    if !metadata_lines.is_empty() {
        lines.push(String::new());
        lines.push("Attachment metadata:".to_owned());
        lines.extend(metadata_lines);
    }
    lines.join("\n")
}

/// `buildChatRenamePrompt(messages)`.
pub fn build_chat_rename_prompt(messages: &[Value]) -> String {
    let conversational: Vec<(usize, &Object)> = messages
        .iter()
        .enumerate()
        .filter_map(|(index, value)| value.as_object().map(|message| (index, message)))
        .filter(|(_, message)| {
            let role = message.get("role").and_then(Value::as_str);
            (role == Some("user") || role == Some("assistant")) && !is_hook_blocked_prompt(message)
        })
        .collect();
    let first_user =
        conversational.iter().position(|(_, message)| message.get("role").and_then(Value::as_str) == Some("user"));
    let original_index = first_user.unwrap_or(0);
    let original_message = conversational.get(original_index).map(|(index, message)| (*index, *message));
    let original = original_message
        .map(|(_, message)| truncate_utf8(&title_message_excerpt(message), CHAT_RENAME_ORIGINAL_BUDGET))
        .unwrap_or_default();

    let recent_candidates: Vec<&Object> = conversational
        .iter()
        .filter(|(index, _)| original_message.is_none_or(|(original_index, _)| *index != original_index))
        .map(|(_, message)| *message)
        .collect();
    let start = recent_candidates.len().saturating_sub(CHAT_RENAME_RECENT_MESSAGES);
    let mut recent: Vec<String> = Vec::new();
    let mut recent_bytes = 0usize;
    for message in recent_candidates[start..].iter().rev() {
        let excerpt = title_message_excerpt(message);
        if excerpt.is_empty() {
            continue;
        }
        let separator_bytes: usize = if recent.is_empty() { 0 } else { 2 };
        let remaining = (CHAT_RENAME_RECENT_BUDGET as isize) - (recent_bytes as isize) - separator_bytes as isize;
        if remaining <= 0 {
            break;
        }
        let bounded = truncate_utf8(&excerpt, usize::min(2_000, remaining as usize));
        if bounded.is_empty() {
            break;
        }
        recent_bytes += bounded.len() + separator_bytes;
        recent.insert(0, bounded);
    }

    let mut lines = vec![
        "Create a new title for this existing coding conversation.".to_owned(),
        "Return only the title, with no JSON, Markdown, quotes, or prefix.".to_owned(),
        "Rules:".to_owned(),
        "- Summarize the actual task or outcome instead of repeating a message verbatim.".to_owned(),
        "- Keep it short and specific, ideally 3-8 words.".to_owned(),
        "- Do not end with punctuation.".to_owned(),
        "- Use only facts in the conversation excerpts.".to_owned(),
        String::new(),
        "Original user request:".to_owned(),
        if original.is_empty() { "No user request was recorded.".to_owned() } else { original },
    ];
    if !recent.is_empty() {
        lines.push(String::new());
        lines.push("Recent conversation:".to_owned());
        lines.push(recent.join("\n\n"));
    }
    lines.join("\n")
}

/// `DEFAULT_CHAT_TITLE` for callers that only hold this module's imports.
pub const NEW_AGENT_TITLE: &str = DEFAULT_CHAT_TITLE;
