//! Chat-record contracts the store validates (`renderer/shared/chat-visibility.ts`,
//! `chat-started-by.ts`, `chat-copy-contract.ts`, `main/services/chat-title-policy.ts`).

use aiden_composer_core::draft_store::words_or_chips;
use aiden_json::{Object, Value};
use aiden_shared::js::is_safe_integer;

/// `DEFAULT_CHAT_TITLE`.
pub const DEFAULT_CHAT_TITLE: &str = "New agent";
/// `MAX_CHAT_TITLE_LENGTH`.
pub const MAX_CHAT_TITLE_LENGTH: usize = 50;
/// `MAX_CHAT_TITLE_CHARS` (`renderer/shared/chat-copy-contract.ts`).
pub const MAX_CHAT_TITLE_CHARS: usize = 120;
/// `MAX_FORK_SUMMARY_INSTRUCTIONS_CHARS`.
pub const MAX_FORK_SUMMARY_INSTRUCTIONS_CHARS: usize = 1_000;
/// `MAX_FORK_SUMMARY_TEXT_CHARS`.
pub const MAX_FORK_SUMMARY_TEXT_CHARS: usize = 32_000;
/// `MAX_FORK_SUMMARY_FILES`.
pub const MAX_FORK_SUMMARY_FILES: usize = 200;
/// `MAX_FORK_SUMMARY_PATH_CHARS`.
const MAX_FORK_SUMMARY_PATH_CHARS: usize = 1_024;
/// `FORK_SUMMARY_HOLD_MESSAGE`.
pub const FORK_SUMMARY_HOLD_MESSAGE: &str =
    "This fork is waiting for its summary. Wait for it, retry it, or continue without it.";

fn id_matches(value: &str, max: usize, extra: &[u8]) -> bool {
    (1..=max).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_alphanumeric() || extra.contains(&b))
}

fn has_exactly(record: &Object, keys: &[&str]) -> bool {
    record.len() == keys.len() && keys.iter().all(|k| record.contains_key(k))
}

fn timestamp(value: Option<&Value>) -> Option<f64> {
    value.and_then(Value::as_f64).filter(|n| is_safe_integer(*n) && *n >= 0.0)
}

/// `parseChatOwnerV1`.
pub fn parse_chat_owner_v1(value: &Value) -> Option<Value> {
    let record = value.as_object()?;
    if !has_exactly(record, &["kind", "projectId"]) || record.get("kind")?.as_str()? != "design-project" {
        return None;
    }
    let project = record.get("projectId")?.as_str()?;
    let first = project.bytes().next()?;
    (first.is_ascii_alphanumeric() && id_matches(project, 128, b"._-"))
        .then(|| aiden_json::json!({ "kind": "design-project", "projectId": project }))
}

/// `parseChatStartedByV1`.
pub fn parse_chat_started_by_v1(value: &Value) -> Option<Value> {
    let record = value.as_object()?;
    if record.get("version")?.as_f64()? != 1.0 {
        return None;
    }
    let chat_id = record.get("chatId")?.as_str()?;
    if !id_matches(chat_id, 128, b"._:-") {
        return None;
    }
    let at = timestamp(record.get("at"))?;
    match record.get("kind")?.as_str()? {
        "chat" if has_exactly(record, &["version", "kind", "chatId", "at"]) => {
            Some(aiden_json::json!({ "version": 1, "kind": "chat", "chatId": chat_id, "at": at }))
        }
        "bot" if has_exactly(record, &["version", "kind", "botId", "chatId", "at"]) => {
            let bot = record.get("botId")?.as_str()?;
            id_matches(bot, 160, b"._:-")
                .then(|| aiden_json::json!({ "version": 1, "kind": "bot", "botId": bot, "chatId": chat_id, "at": at }))
        }
        _ => None,
    }
}

fn lineage_id(value: Option<&Value>) -> Option<&str> {
    value.and_then(Value::as_str).filter(|s| id_matches(s, 160, b"_-"))
}

fn bounded_text(value: &Value, maximum: usize) -> Option<&str> {
    let text = value.as_str()?;
    let utf16_len = text.encode_utf16().count();
    (utf16_len > 0 && utf16_len <= maximum).then_some(text)
}

fn summary_paths(value: &Value) -> Option<Vec<Value>> {
    let items = value.as_array()?;
    if items.len() > MAX_FORK_SUMMARY_FILES {
        return None;
    }
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let path = bounded_text(item, MAX_FORK_SUMMARY_PATH_CHARS)?;
        out.push(Value::from(path));
    }
    Some(out)
}

/// Strict, exact-shape parser for a fork summary (`parseChatForkSummaryV1`).
pub fn parse_chat_fork_summary_v1(value: &Value) -> Option<Value> {
    const SUMMARY_KEYS: [&str; 6] = ["state", "afterMessageId", "instructions", "text", "files", "error"];
    let record = value.as_object()?;
    if record.keys().any(|key| !SUMMARY_KEYS.contains(&key.as_str())) {
        return None;
    }
    let state = record.get("state")?.as_str().filter(|s| matches!(*s, "pending" | "ready" | "failed"))?;
    let after_message_id = lineage_id(record.get("afterMessageId"))?;
    let mut summary = Object::new();
    summary.insert("state", state.into());
    summary.insert("afterMessageId", after_message_id.into());
    for (key, maximum) in [
        ("instructions", MAX_FORK_SUMMARY_INSTRUCTIONS_CHARS),
        ("text", MAX_FORK_SUMMARY_TEXT_CHARS),
        ("error", MAX_FORK_SUMMARY_INSTRUCTIONS_CHARS),
    ] {
        if let Some(raw) = record.get(key) {
            let text = bounded_text(raw, maximum)?;
            summary.insert(key, text.into());
        }
    }
    if let Some(raw_files) = record.get("files") {
        let files = raw_files.as_object()?;
        if files.len() != 2 {
            return None;
        }
        let read = summary_paths(files.get("read")?)?;
        let modified = summary_paths(files.get("modified")?)?;
        let mut files_out = Object::new();
        files_out.insert("read", Value::Array(read));
        files_out.insert("modified", Value::Array(modified));
        summary.insert("files", Value::Object(files_out));
    }
    Some(Value::Object(summary))
}

/// `parseChatForkLineageV1`: strict exact-shape parser. A damaged summary is dropped on its own:
/// the fork stays a plain fork.
pub fn parse_chat_fork_lineage_v1(value: &Value) -> Option<Value> {
    let record = value.as_object()?;
    let keys: Vec<&String> = record.keys().filter(|k| k.as_str() != "summary").collect();
    if keys.len() != 4 || !["chatId", "messageId", "position", "at"].iter().all(|k| record.contains_key(k)) {
        return None;
    }
    let chat_id = lineage_id(record.get("chatId"))?;
    let message_id = lineage_id(record.get("messageId"))?;
    let position = record.get("position")?.as_str().filter(|p| *p == "after" || *p == "before")?;
    let at = timestamp(record.get("at"))?;
    let mut out = Object::new();
    out.insert("chatId", chat_id.into());
    out.insert("messageId", message_id.into());
    out.insert("position", position.into());
    out.insert("at", Value::Number(at));
    if let Some(summary) = record.get("summary").and_then(parse_chat_fork_summary_v1) {
        out.insert("summary", summary);
    }
    Some(Value::Object(out))
}

/// `forkSummaryHoldsSend(lineage)`.
pub fn fork_summary_holds_send(lineage: Option<&Value>) -> bool {
    let state = lineage.and_then(|l| l.get("summary")).and_then(|s| s.get("state")).and_then(Value::as_str);
    matches!(state, Some("pending" | "failed"))
}

/// `isDefaultChatTitle`.
pub fn is_default_chat_title(title: &str) -> bool {
    let normalized = aiden_shared::js::trim(title).to_lowercase();
    normalized == DEFAULT_CHAT_TITLE.to_lowercase() || normalized == "new chat"
}

/// `canReplaceGeneratedChatTitle`.
pub fn can_replace_generated_chat_title(current: &str, seed: &str) -> bool {
    let current = aiden_shared::js::trim(current);
    is_default_chat_title(current) || current == aiden_shared::js::trim(seed)
}

/// `value.replace(/\s+/g, " ").trim()`.
fn compact(value: &str) -> String {
    let mut out = String::new();
    let mut gap = false;
    for c in value.chars() {
        if aiden_shared::js::is_js_whitespace(c) {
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

/// `truncate`: UTF-16 length, as JS strings measure.
fn truncate(value: &str) -> String {
    let units: Vec<u16> = value.encode_utf16().collect();
    if units.len() <= MAX_CHAT_TITLE_LENGTH {
        return value.to_owned();
    }
    let head = String::from_utf16_lossy(&units[..MAX_CHAT_TITLE_LENGTH - 3]);
    format!("{}...", head.trim_end_matches(aiden_shared::js::is_js_whitespace))
}

/// `isGrabbedElementThumbnailId`: `grab-thumb_<element id>`.
fn is_grabbed_element_thumbnail(attachment: &Value) -> bool {
    attachment.get("id").and_then(Value::as_str).is_some_and(|id| id.starts_with("grab-thumb_"))
}

/// `deriveChatTitleSeed(message)`.
pub fn derive_chat_title_seed(message: &Value) -> String {
    // What the person wrote, and not how a quote is framed for the model.
    let content = compact(&words_or_chips(message.get("content").and_then(Value::as_str).unwrap_or_default()));
    if !content.is_empty() {
        return truncate(&content);
    }
    if let Some(element) = message.get("grabbedElements").and_then(Value::as_array).and_then(|a| a.first()) {
        let label = compact(element.get("label").and_then(Value::as_str).unwrap_or_default());
        return truncate(&format!("Element: {}", if label.is_empty() { "Element" } else { &label }));
    }
    let attachments = message.get("attachments").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    let Some(first) = attachments.iter().find(|a| !is_grabbed_element_thumbnail(a)).or(attachments.first()) else {
        return DEFAULT_CHAT_TITLE.to_owned();
    };
    let prefix = if first.get("kind").and_then(Value::as_str) == Some("image") { "Image" } else { "File" };
    let name = compact(first.get("name").and_then(Value::as_str).unwrap_or_default());
    truncate(&format!("{prefix}: {}", if name.is_empty() { "Attachment" } else { &name }))
}

/// `chatSurface(chat)`.
pub fn chat_surface(chat: &Object) -> &'static str {
    if chat.contains_key("owner") {
        "feature"
    } else if chat.contains_key("botId") {
        "bot"
    } else if chat.get("workspaceId").and_then(Value::as_str) == Some("assistant") {
        "assistant"
    } else if chat.get("ephemeral") == Some(&Value::Bool(true)) {
        "ephemeral"
    } else {
        "regular"
    }
}

/// `isUserVisibleChat(chat)`: true for an ordinary user chat (surface "regular").
pub fn is_user_visible_chat(chat: &Object) -> bool {
    chat_surface(chat) == "regular"
}

/// `FEATURE_OWNED_CHAT_RUN_REFUSAL`.
pub const FEATURE_OWNED_CHAT_RUN_REFUSAL: &str = "This conversation belongs to a feature that is no longer available.";

/// `chatRunRefusal(chat)`: why a chat may not start an ordinary agent run, or `None`.
///
/// Any present owner refuses, even a malformed one: fail closed.
pub fn chat_run_refusal(chat: &Object) -> Option<&'static str> {
    (chat_surface(chat) == "feature").then_some(FEATURE_OWNED_CHAT_RUN_REFUSAL)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiden_json::json;

    #[test]
    fn title_seed_compacts_and_truncates_like_the_ts_policy() {
        assert_eq!(
            derive_chat_title_seed(&json!({ "content": "  Investigate \n reconnect  " })),
            "Investigate reconnect"
        );
        let long = "word ".repeat(20);
        let seed = derive_chat_title_seed(&json!({ "content": long }));
        assert_eq!(seed.encode_utf16().count(), 50);
        assert!(seed.ends_with("..."));
        assert_eq!(
            derive_chat_title_seed(
                &json!({ "content": "", "attachments": [{ "id": "a", "kind": "image", "name": "p.png" }] })
            ),
            "Image: p.png"
        );
        assert_eq!(derive_chat_title_seed(&json!({ "content": " " })), DEFAULT_CHAT_TITLE);
        assert!(is_default_chat_title(" new CHAT "));
    }
}
