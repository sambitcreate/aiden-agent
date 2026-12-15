//! Bot hand-offs (plan §4): a step the Bot hands back to the person, such as
//! "Needs you: Enter the 2FA code for your bank.", answered with I’m done or Skip.
//!
//! This module holds the shapes every surface reads, their bounds, and the parsers for what
//! comes back out of the durable transcript (`renderer/shared/bot-handoffs.ts`).

use aiden_json::{Object, Value};
use url::Url;

use super::rules::credential_rule_ids;
use super::util::{collapse_js_whitespace, has_exact_keys, is_bounded_bot_text_value, js_trim, trim_end_js};

/// `BOT_HANDOFF_TOOL_NAME`.
pub const BOT_HANDOFF_TOOL_NAME: &str = "hand_off";
/// `BOT_SIGN_IN_TOOL_NAME`.
pub const BOT_SIGN_IN_TOOL_NAME: &str = "sign_in";
/// `BOT_HANDOFF_ACTION_MAX_CHARS`.
pub const BOT_HANDOFF_ACTION_MAX_CHARS: usize = 160;
/// `BOT_HANDOFF_WHY_MAX_CHARS`.
pub const BOT_HANDOFF_WHY_MAX_CHARS: usize = 400;
/// `BOT_HANDOFF_NOTE_MAX_CHARS`.
pub const BOT_HANDOFF_NOTE_MAX_CHARS: usize = 4_000;
/// `BOT_HANDOFF_URL_MAX_CHARS`.
pub const BOT_HANDOFF_URL_MAX_CHARS: usize = 2_048;
/// `BOT_HANDOFF_RESULT_ENTRY_KIND`.
pub const BOT_HANDOFF_RESULT_ENTRY_KIND: &str = "aiden.handoff-result";

const RULE_ID_MAX_CHARS: usize = 128;
const RULE_LABEL_MAX_CHARS: usize = 200;
const TOOL_CALL_ID_MAX_CHARS: usize = 256;

/// `BotHandoffKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BotHandoffKind {
    /// `"action"`.
    Action,
    /// `"sign_in"`.
    SignIn,
}

impl BotHandoffKind {
    /// The TS string value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Action => "action",
            Self::SignIn => "sign_in",
        }
    }

    /// Parse a TS string value.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "action" => Some(Self::Action),
            "sign_in" => Some(Self::SignIn),
            _ => None,
        }
    }
}

/// `BotHandoffOutcome`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BotHandoffOutcome {
    /// `"done"`.
    Done,
    /// `"skipped"`.
    Skipped,
}

impl BotHandoffOutcome {
    /// The TS string value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::Skipped => "skipped",
        }
    }

    /// Parse a TS string value.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "done" => Some(Self::Done),
            "skipped" => Some(Self::Skipped),
            _ => None,
        }
    }
}

/// `BotHandoffSource`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BotHandoffSource {
    /// `"tool"`.
    Tool,
    /// `"rule"`.
    Rule,
}

/// `BotHandoffTarget`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BotHandoffTarget {
    /// `"browser"`.
    Browser,
    /// `"computer"`.
    Computer,
}

/// `BotHandoffRule`: the rule that made a hand-off, as the card names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotHandoffRule {
    /// Rule id.
    pub id: String,
    /// Rule label.
    pub label: String,
}

/// `BotHandoffAnswer`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotHandoffAnswer {
    /// Outcome.
    pub outcome: BotHandoffOutcome,
    /// What the person typed with their answer, if anything.
    pub note: Option<String>,
}

/// `BotHandoffResultDetails`: the person's answer as the transcript keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotHandoffResultDetails {
    /// Card kind.
    pub kind: BotHandoffKind,
    /// Outcome.
    pub outcome: BotHandoffOutcome,
    /// Card action text.
    pub action: String,
    /// Optional note.
    pub note: Option<String>,
    /// Sign-in origin (an https origin).
    pub origin: Option<String>,
    /// Rule entries: the call the rule handed off.
    pub tool_call_id: Option<String>,
    /// Rule entries: the rule that handed it off.
    pub rule: Option<BotHandoffRule>,
}

impl BotHandoffResultDetails {
    /// The TS JSON shape, omitting absent optional fields.
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("kind", Value::from(self.kind.as_str()));
        out.insert("outcome", Value::from(self.outcome.as_str()));
        out.insert("action", Value::from(self.action.as_str()));
        if let Some(note) = &self.note {
            out.insert("note", Value::from(note.as_str()));
        }
        if let Some(origin) = &self.origin {
            out.insert("origin", Value::from(origin.as_str()));
        }
        if let Some(tool_call_id) = &self.tool_call_id {
            out.insert("toolCallId", Value::from(tool_call_id.as_str()));
        }
        if let Some(rule) = &self.rule {
            let mut rule_value = Object::new();
            rule_value.insert("id", Value::from(rule.id.as_str()));
            rule_value.insert("label", Value::from(rule.label.as_str()));
            out.insert("rule", Value::Object(rule_value));
        }
        Value::Object(out)
    }
}

/// `botHandoffTakesNote`: whether an answer to this card may carry a note.
pub fn bot_handoff_takes_note(rule: Option<&BotHandoffRule>, takes_note: Option<bool>) -> bool {
    if takes_note == Some(false) {
        return false;
    }
    match rule {
        None => true,
        Some(rule) => !credential_rule_ids().contains(&rule.id.as_str()),
    }
}

/// `boundedText`: a well-formed non-empty string within its bounds whose trim is non-empty.
fn bounded_text(value: Option<&Value>, maximum: usize) -> Option<&str> {
    let text = value.and_then(|v| v.as_js_string())?;
    if text.has_lone_surrogates() {
        return None;
    }
    let text = text.as_str();
    (is_bounded_bot_text_value(value, maximum, false) && !js_trim(text).is_empty()).then_some(text)
}

/// `withoutBotHandoffControls`: drop invisible and direction-changing characters, turn Unicode
/// line and paragraph separators into plain newlines, and keep tabs, line breaks, ZWJ and ZWNJ.
pub fn without_bot_handoff_controls(text: &str) -> String {
    text.chars()
        .filter_map(|ch| match ch as u32 {
            0x0000..=0x0008
            | 0x000E..=0x001F
            | 0x007F..=0x009F
            | 0x00AD
            | 0x061C
            | 0x180E
            | 0x200B
            | 0x200E
            | 0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x2064
            | 0x2066..=0x206F
            | 0xFEFF
            | 0xFFF9..=0xFFFB => None,
            0x2028 | 0x2029 => Some('\n'),
            _ => Some(ch),
        })
        .collect()
}

/// `normalizeBotHandoffAction`: collapse whitespace and drop trailing full stops.
pub fn normalize_bot_handoff_action(text: &str) -> String {
    let clean = without_bot_handoff_controls(text);
    let collapsed = collapse_js_whitespace(&clean);
    let trimmed = collapsed.trim_end_matches(['.', '\u{3002}']);
    trim_end_js(trimmed).to_owned()
}

fn parse_https_url(raw: &str) -> Option<Url> {
    let parsed = Url::parse(raw).ok()?;
    (parsed.scheme() == "https"
        && parsed.host_str().is_some_and(|host| !host.is_empty())
        && parsed.username().is_empty()
        && parsed.password().is_none_or(str::is_empty))
    .then_some(parsed)
}

/// `isBotHandoffOpenUrl`: an absolute `https:` URL with a host, no user name or password, no
/// surrounding whitespace, at most 2,048 characters.
pub fn is_bot_handoff_open_url(url: &str) -> bool {
    if url.is_empty() || url.encode_utf16().count() > BOT_HANDOFF_URL_MAX_CHARS {
        return false;
    }
    if js_trim(url) != url {
        return false;
    }
    parse_https_url(url).is_some()
}

/// `isBotHandoffOrigin`: an https origin as `URL.origin` prints it ("https://github.com").
pub fn is_bot_handoff_origin_value(value: &Value) -> bool {
    let Some(value) = value.as_str() else { return false };
    if !is_bot_handoff_open_url(value) {
        return false;
    }
    parse_https_url(value).is_some_and(|parsed| parsed.origin().ascii_serialization() == value)
}

/// `isBotHandoffOrigin` for a Rust string.
pub fn is_bot_handoff_origin(value: &str) -> bool {
    is_bot_handoff_origin_value(&Value::from(value))
}

fn rule_of(value: Option<&Value>) -> Option<BotHandoffRule> {
    let object = value?.as_object()?;
    let id = bounded_text(object.get("id"), RULE_ID_MAX_CHARS)?;
    let label = bounded_text(object.get("label"), RULE_LABEL_MAX_CHARS)?;
    Some(BotHandoffRule { id: id.to_owned(), label: label.to_owned() })
}

/// `botHandoffAnswerOf`: the person's answer to a card, or `None` when not exactly `{ outcome, note? }`.
pub fn bot_handoff_answer_of(value: &Value) -> Option<BotHandoffAnswer> {
    let object = value.as_object()?;
    if !has_exact_keys(object, &["outcome"], &["note"]) {
        return None;
    }
    let outcome =
        object.get("outcome").and_then(|v| v.as_js_string()).and_then(|s| BotHandoffOutcome::parse(s.as_str()))?;
    let Some(note_value) = object.get("note") else {
        return Some(BotHandoffAnswer { outcome, note: None });
    };
    let note = bounded_text(Some(note_value), BOT_HANDOFF_NOTE_MAX_CHARS)?;
    Some(BotHandoffAnswer { outcome, note: Some(js_trim(note).to_owned()) })
}

/// `botHandoffResultOf`: a hand-off answer from the transcript, or `None` for anything else.
pub fn bot_handoff_result_of(details: &Value) -> Option<BotHandoffResultDetails> {
    let object = details.as_object()?;
    let kind = object.get("kind").and_then(Value::as_str).and_then(BotHandoffKind::parse)?;
    let outcome = object.get("outcome").and_then(Value::as_str).and_then(BotHandoffOutcome::parse)?;
    let action = bounded_text(object.get("action"), BOT_HANDOFF_ACTION_MAX_CHARS)?.to_owned();
    let note = match object.get("note") {
        None => None,
        Some(value) => Some(bounded_text(Some(value), BOT_HANDOFF_NOTE_MAX_CHARS)?.to_owned()),
    };
    let origin = match object.get("origin") {
        None => None,
        Some(value) if is_bot_handoff_origin_value(value) => Some(value.as_str().unwrap_or_default().to_owned()),
        Some(_) => return None,
    };
    let tool_call_id = match object.get("toolCallId") {
        None => None,
        Some(value) => Some(bounded_text(Some(value), TOOL_CALL_ID_MAX_CHARS)?.to_owned()),
    };
    let rule = match object.get("rule") {
        None => None,
        Some(value) => Some(rule_of(Some(value))?),
    };
    Some(BotHandoffResultDetails { kind, outcome, action, note, origin, tool_call_id, rule })
}

/// `signInHost`: the host a sign-in names ("github.com"), from its origin, else its action text.
fn sign_in_host(action: &str, origin: Option<&str>) -> String {
    if let Some(origin) = origin
        && let Some(parsed) = parse_https_url(origin)
    {
        let host = parsed.host_str().unwrap_or_default();
        return parsed.port().map_or_else(|| host.to_owned(), |port| format!("{host}:{port}"));
    }
    action.strip_prefix("Sign in to ").unwrap_or(action).to_owned()
}

/// `botHandoffResultLine`: "You did this: …", "You skipped this: …", "You signed in to …".
pub fn bot_handoff_result_line(
    kind: BotHandoffKind,
    outcome: BotHandoffOutcome,
    action: &str,
    origin: Option<&str>,
) -> String {
    if outcome == BotHandoffOutcome::Skipped {
        return format!("You skipped this: {action}");
    }
    if kind == BotHandoffKind::SignIn {
        return format!("You signed in to {}", sign_in_host(action, origin));
    }
    format!("You did this: {action}")
}

#[cfg(test)]
mod tests {
    use super::*;

    // rust-only: links follow the WHATWG parser, as `new URL` does.
    #[test]
    fn links_and_origins_follow_the_url_standard() {
        assert!(is_bot_handoff_open_url("https://b\u{fc}cher.example/a b"));
        assert!(is_bot_handoff_origin("https://[::1]:8443"));
        assert!(!is_bot_handoff_origin("https://127.1"), "the origin prints 127.0.0.1");
        assert!(!is_bot_handoff_origin("https://github.com:443"));
        for refused in
            ["https://github.com\\@evil.example", "https://me:pw@github.com", "http://github.com", "https://"]
        {
            assert!(!is_bot_handoff_open_url(refused) || !is_bot_handoff_origin(refused), "{refused}");
        }
        assert!(!is_bot_handoff_open_url("https://me:pw@github.com"));
    }
}
