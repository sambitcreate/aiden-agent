//! Safe step descriptors for Bot tool calls (`main/services/bot-runtime/bot-activity-detail.ts`).

use std::sync::OnceLock;

use aiden_analytics::diagnostic_contract::sanitize_diagnostic_text;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::bot_activity::{BOT_APP_LABEL_CHARS, BotToolPhase, bot_tool_app, bot_tool_phase, bot_tool_step_label};

/// Maximum displayed characters for a step detail.
pub const BOT_STEP_DETAIL_CHARS: usize = 80;

/// Longest argument read before redaction.
const RAW_DETAIL_CHARS: usize = 16_000;

fn format_chars_regex() -> Option<&'static Regex> {
    static RE: OnceLock<Option<Regex>> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\p{Cf}").ok()).as_ref()
}

/// One Bot tool call, as the chat may show it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotStepDescriptor {
    /// Phase kind.
    pub kind: BotToolPhase,
    /// Past-tense label.
    pub label: String,
    /// Optional short, redacted detail.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Optional app / peer label.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
}

fn as_object(value: &Value) -> Option<&Map<String, Value>> {
    value.as_object()
}

fn string_of(value: Option<&Value>) -> Option<&str> {
    let s = value?.as_str()?;
    if s.trim().is_empty() { None } else { Some(s) }
}

fn base_name(value: Option<&Value>) -> Option<String> {
    let text = string_of(value)?;
    let normalized = text.replace('\\', "/");
    normalized.split('/').rfind(|p| !p.is_empty()).map(str::to_owned)
}

/// Drops the last word and the whitespace before it in linear time.
fn cut_at_last_whitespace(text: &str) -> &str {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut end = chars.len();
    while end > 0 && !chars[end - 1].1.is_whitespace() {
        end -= 1;
    }
    if end == 0 {
        return text;
    }
    while end > 0 && chars[end - 1].1.is_whitespace() {
        end -= 1;
    }
    if end == chars.len() { text } else { &text[..chars[end].0] }
}

fn bounded(value: Option<&str>) -> Option<String> {
    let value = value?;
    let stripped = match format_chars_regex() {
        Some(re) => re.replace_all(value, ""),
        None => std::borrow::Cow::Borrowed(value),
    };
    let points: Vec<char> = stripped.chars().collect();
    let window = if points.len() > RAW_DETAIL_CHARS {
        let slice: String = points[..RAW_DETAIL_CHARS].iter().collect();
        cut_at_last_whitespace(&slice).to_owned()
    } else {
        stripped.into_owned()
    };
    let clean = sanitize_diagnostic_text(&window, RAW_DETAIL_CHARS);
    if clean.is_empty() {
        return None;
    }
    let shown: Vec<char> = clean.chars().collect();
    if shown.len() > BOT_STEP_DETAIL_CHARS {
        let prefix: String = shown[..BOT_STEP_DETAIL_CHARS - 1].iter().collect();
        Some(format!("{}…", prefix.trim_end()))
    } else {
        Some(clean)
    }
}

fn raw_detail(tool_name: &str, kind: BotToolPhase, args: Option<&Map<String, Value>>) -> Option<String> {
    let args = args?;
    match kind {
        BotToolPhase::Reading | BotToolPhase::Editing => {
            if tool_name == "glob" || tool_name == "grep" {
                string_of(args.get("pattern")).map(str::to_owned)
            } else {
                base_name(args.get("path").or_else(|| args.get("filePath")).or_else(|| args.get("directory")))
            }
        }
        BotToolPhase::Command => string_of(args.get("description")).map(str::to_owned),
        BotToolPhase::Searching => string_of(args.get("query")).map(str::to_owned),
        BotToolPhase::App => {
            if tool_name == "computer" {
                string_of(args.get("intent")).map(str::to_owned)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Build a safe, redacted [`BotStepDescriptor`] for one tool call.
pub fn bot_step_descriptor(tool_name: &str, args: &Value) -> BotStepDescriptor {
    let obj = as_object(args);
    let app = if tool_name == "message_bot" {
        bounded(string_of(obj.and_then(|m| m.get("bot"))))
            .map(|s| s.chars().take(BOT_APP_LABEL_CHARS).collect::<String>())
    } else {
        bot_tool_app(tool_name)
    };
    let kind = bot_tool_phase(tool_name, app.as_deref());
    let detail = bounded(raw_detail(tool_name, kind, obj).as_deref());
    let listed_bots =
        tool_name == "message_bot" && obj.and_then(|m| m.get("action")).and_then(Value::as_str) == Some("list");
    let label = if listed_bots {
        "Checked which Bots to message".to_owned()
    } else {
        bot_tool_step_label(tool_name, kind, app.as_deref())
    };
    BotStepDescriptor { kind, label, detail, app }
}
