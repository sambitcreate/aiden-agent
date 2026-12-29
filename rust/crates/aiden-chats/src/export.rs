//! `main/services/chat-export.ts`: the versioned Aiden chat export, its bounded
//! representation, the owner-only durable write, and the save-dialog file name.

use std::path::Path;
use std::sync::OnceLock;

use aiden_core::Clock;
use aiden_fs::durable::{WriteAtomic, write_file_atomic};
use aiden_json::{JsString, Object, Value};

/// `AIDEN_CHAT_EXPORT_VERSION`.
pub const AIDEN_CHAT_EXPORT_VERSION: u32 = 1;
const MAX_EXPORT_BYTES: usize = 64 * 1024 * 1024;
const MAX_EXPORT_MESSAGES: usize = 10_000;
const EXPORT_BASE_NAME_MAX_BYTES: usize = 150;

/// `jsonStringBytesBounded(value, remaining)`: the exact UTF-8 byte count of
/// `JSON.stringify(value)`, bounded before allocating.
pub fn json_string_bytes_bounded(value: &str, remaining: usize) -> usize {
    let text = JsString::from(value);
    if text.utf16_len() + 2 > remaining {
        return remaining + 1;
    }
    let units = text.to_utf16();
    let mut bytes = 2usize;
    let mut index = 0usize;
    while index < units.len() {
        let code = units[index];
        if code == 0x22 || code == 0x5c {
            bytes += 2;
        } else if code <= 0x1f {
            bytes += if matches!(code, 0x08 | 0x09 | 0x0a | 0x0c | 0x0d) { 2 } else { 6 };
        } else if code <= 0x7f {
            bytes += 1;
        } else if code <= 0x7ff {
            bytes += 2;
        } else if (0xd800..=0xdbff).contains(&code) {
            let next = units.get(index + 1).copied();
            if next.is_some_and(|next| (0xdc00..=0xdfff).contains(&next)) {
                bytes += 4;
                index += 1;
            } else {
                bytes += 6;
            }
        } else if (0xdc00..=0xdfff).contains(&code) {
            bytes += 6;
        } else {
            bytes += 3;
        }
        if bytes > remaining {
            return remaining + 1;
        }
        index += 1;
    }
    bytes
}

struct ExportBudget {
    charged: usize,
}

impl ExportBudget {
    fn new() -> Self {
        Self { charged: 4 * 1024 }
    }

    fn charge(&mut self, text: Option<&str>) -> Result<(), String> {
        let Some(text) = text else { return Ok(()) };
        let remaining = MAX_EXPORT_BYTES.saturating_sub(self.charged);
        self.charged += json_string_bytes_bounded(text, remaining);
        if self.charged > MAX_EXPORT_BYTES {
            return Err("This chat is too large to export as one Aiden file.".to_owned());
        }
        Ok(())
    }

    fn charge_message(&mut self, message: &Value) -> Result<(), String> {
        self.charged += 512;
        self.charge(message.get("id").and_then(Value::as_str))?;
        self.charge(message.get("role").and_then(Value::as_str))?;
        self.charge(message.get("content").and_then(Value::as_str))?;
        self.charge(message.get("model").and_then(Value::as_str))?;
        if let Some(skill) = message.get("skill") {
            self.charge(skill.get("name").and_then(Value::as_str))?;
            self.charge(skill.get("source").and_then(Value::as_str))?;
        }
        for attachment in message.get("attachments").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default() {
            self.charged += 256;
            self.charge(attachment.get("id").and_then(Value::as_str))?;
            self.charge(attachment.get("name").and_then(Value::as_str))?;
            self.charge(attachment.get("mimeType").and_then(Value::as_str))?;
            let payload = if matches!(attachment.get("kind").and_then(Value::as_str), Some("image" | "document")) {
                attachment.get("data")
            } else {
                attachment.get("text")
            };
            self.charge(payload.and_then(Value::as_str))?;
        }
        for element in message.get("grabbedElements").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default() {
            self.charged += 256;
            self.charge(Some(&aiden_json::to_string(element)))?;
        }
        if self.charged > MAX_EXPORT_BYTES {
            return Err("This chat is too large to export as one Aiden file.".to_owned());
        }
        Ok(())
    }
}

fn assert_export_representation_bounded(value: &Value) -> Result<(), String> {
    let messages = value
        .get("chat")
        .and_then(|chat| chat.get("messages"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    if messages.len() > MAX_EXPORT_MESSAGES {
        return Err("This chat has too many messages to export safely.".to_owned());
    }
    let mut budget = ExportBudget::new();
    budget.charge(value.get("exportedAt").and_then(Value::as_str))?;
    if let Some(chat) = value.get("chat") {
        budget.charge(chat.get("title").and_then(Value::as_str))?;
        budget.charge(chat.get("workspaceId").and_then(Value::as_str))?;
        budget.charge(chat.get("providerId").and_then(Value::as_str))?;
        budget.charge(chat.get("model").and_then(Value::as_str))?;
    }
    for message in messages {
        budget.charge_message(message)?;
    }
    Ok(())
}

fn safe_timestamp(value: Option<&Value>) -> Option<f64> {
    value.and_then(Value::as_f64).filter(|n| aiden_shared::js::is_safe_integer(*n) && *n >= 0.0)
}

fn validate_projected(value: &mut Value) -> Result<(), String> {
    let Some(root) = value.as_object_mut() else {
        return Err("This chat contains an invalid visible message.".to_owned());
    };
    let Some(chat) = root.get_mut("chat").and_then(Value::as_object_mut) else {
        return Err("This chat contains an invalid visible message.".to_owned());
    };
    let created_at = safe_timestamp(chat.get("createdAt"))
        .ok_or_else(|| "This chat contains invalid session timestamps.".to_owned())?;
    let updated_at = safe_timestamp(chat.get("updatedAt"))
        .ok_or_else(|| "This chat contains invalid session timestamps.".to_owned())?;
    chat.insert("createdAt", Value::Number(created_at));
    chat.insert("updatedAt", Value::Number(updated_at));
    let messages = match chat.get_mut("messages").and_then(Value::as_array_mut) {
        Some(messages) => messages,
        None => return Ok(()),
    };
    for message in messages.iter_mut() {
        let record =
            message.as_object_mut().ok_or_else(|| "This chat contains an invalid visible message.".to_owned())?;
        let role = record.get("role").and_then(Value::as_str).unwrap_or_default();
        if role != "user" && role != "assistant" {
            return Err("This chat contains an invalid visible message.".to_owned());
        }
        if record.get("id").and_then(Value::as_str).is_none() {
            return Err("This chat contains an invalid visible message.".to_owned());
        }
        if record.get("content").and_then(Value::as_str).is_none() {
            return Err("This chat contains invalid or oversized visible message text.".to_owned());
        }
        let created_at = safe_timestamp(record.get("createdAt"))
            .ok_or_else(|| "This chat contains an invalid visible message timestamp.".to_owned())?;
        record.insert("createdAt", Value::Number(created_at));
    }
    Ok(())
}

/// `projectAidenChatExport(chat, exportedAt)`: the versioned export document, holding only the
/// visible linear fields.
pub fn project_aiden_chat_export(chat: &Object, exported_at: &str) -> Result<Value, String> {
    let mut projected = crate::renderer::project_aiden_chat_export(chat)?;
    validate_projected(&mut projected)?;
    let existing_chat = projected.as_object_mut().and_then(|root| root.remove("chat")).unwrap_or(Value::Null);
    let mut value = Object::new();
    value.insert("schema", "aiden.chat.export".into());
    value.insert("version", AIDEN_CHAT_EXPORT_VERSION.into());
    value.insert("exportedAt", exported_at.into());
    value.insert("chat", existing_chat);
    Ok(Value::Object(value))
}

/// `writeAidenChatExport(target, chat, exportedAt)`.
pub fn write_aiden_chat_export(target: &Path, chat: &Object, exported_at: &str) -> Result<(), String> {
    let value = project_aiden_chat_export(chat, exported_at)?;
    assert_export_representation_bounded(&value)?;
    let serialized = format!("{}\n", aiden_json::to_string_pretty(&value));
    if serialized.len() > MAX_EXPORT_BYTES {
        return Err("This chat is too large to export as one Aiden file.".to_owned());
    }
    write_file_atomic(
        target,
        serialized.as_bytes(),
        WriteAtomic { mode: Some(0o600), exclusive: true, ..Default::default() },
    )
    .map_err(|error| error.to_string())
}

/// `writeAidenChatExportForRenderer`: failures never reveal the main-owned save path.
pub fn write_aiden_chat_export_for_renderer(target: &Path, chat: &Object) -> Result<(), String> {
    write_aiden_chat_export(target, chat, &current_iso8601())
        .map_err(|_| "Aiden could not write the exported chat.".to_owned())
}

fn current_iso8601() -> String {
    let now_ms = aiden_core::SystemClock::new().now_ms().max(0);
    let now = (now_ms / 1_000) as u64;
    let seconds = (now % 86_400) as u32;
    let days = now / 86_400;
    let (year, month, day) = civil_from_days(days as i64);
    let (hour, minute, second) = (seconds / 3600, (seconds % 3600) / 60, seconds % 60);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.000Z")
}

/// Howard Hinnant's `civil_from_days`.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn replace_forbidden(value: &str) -> String {
    static FORBIDDEN: OnceLock<Option<regex::Regex>> = OnceLock::new();
    let Some(re) = FORBIDDEN.get_or_init(|| regex::Regex::new(r#"[\\/:*?"<>|\p{Cc}\p{Cf}]+"#).ok()) else {
        // The pattern is a constant; keep a plain fallback rather than trusting the regex engine.
        return value.replace(
            |c: char| matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control(),
            " ",
        );
    };
    re.replace_all(value, " ").into_owned()
}

fn collapse_js_whitespace(value: &str) -> String {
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

fn strip_leading_dots_and_space(value: &str) -> &str {
    value.trim_start_matches(|c: char| c == '.' || aiden_shared::js::is_js_whitespace(c))
}

fn utf8_prefix(text: &str, max_bytes: usize) -> String {
    let mut bytes = 0;
    let mut result = String::new();
    for character in text.chars() {
        let size = character.len_utf8();
        if bytes + size > max_bytes {
            break;
        }
        bytes += size;
        result.push(character);
    }
    result
}

/// `boundedUnicodePrefix(value, maxCodeUnits)`, never splitting a surrogate pair.
fn bounded_unicode_prefix(value: &str, max_code_units: usize) -> JsString {
    let text = JsString::from(value);
    let units = text.to_utf16();
    if units.len() <= max_code_units {
        return text;
    }
    let mut end = max_code_units;
    if end > 0
        && end < units.len()
        && (0xd800..=0xdbff).contains(&units[end - 1])
        && (0xdc00..=0xdfff).contains(&units[end])
    {
        end += 1;
    }
    JsString::from_utf16(&units[..end])
}

/// `safeExportFileName(title, options)`.
pub fn safe_export_file_name(title: &str, fallback: Option<&str>, extension: Option<&str>) -> String {
    let bounded = bounded_unicode_prefix(title, 640);
    let nfkc = icu_normalizer::ComposingNormalizerBorrowed::new_nfkc().normalize(bounded.as_str());
    let replaced = replace_forbidden(&nfkc);
    let collapsed = collapse_js_whitespace(&replaced);
    let trimmed = aiden_shared::js::trim(&collapsed);
    let visible = strip_leading_dots_and_space(trimmed);
    let base = aiden_shared::js::trim(&utf8_prefix(visible, EXPORT_BASE_NAME_MAX_BYTES)).to_owned();
    let base = if base.is_empty() { fallback.unwrap_or("Aiden chat").to_owned() } else { base };
    format!("{base}{}", extension.unwrap_or(".aiden-chat.json"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn string_byte_bounds_match_json_stringify() {
        for sample in ["plain", "\0\n\"\\", "\u{1F600}"] {
            assert_eq!(
                json_string_bytes_bounded(sample, usize::MAX),
                aiden_json::to_string(&Value::String(sample.into())).len()
            );
        }
    }
}
