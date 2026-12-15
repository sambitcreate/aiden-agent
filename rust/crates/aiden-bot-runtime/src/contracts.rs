//! Shared renderer contracts for Bot hand-offs and access requests
//! (`renderer/shared/bot-handoffs.ts`, `renderer/shared/bot-access-requests.ts`).

use std::collections::BTreeSet;
use std::sync::LazyLock;

use serde_json::{Value, json};
use url::Url;

pub use aiden_bots::plans::model::{
    BOT_ACCESS_PATH_MAX_BYTES, BOT_RUN_ACCESS_LOCATION_ID, BOT_RUN_ACCESS_LOCATION_LABEL, BOT_WHOLE_MAC_REQUEST,
    BotAccessAuthorization, BotAccessChoice, BotAccessTarget, bot_access_choices_for, bot_session_directory,
    without_bot_handoff_controls,
};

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
/// `BOT_HANDOFF_MEMO`.
pub const BOT_HANDOFF_MEMO: &str = "aiden.handoff";
/// `BOT_SIGN_IN_MEMO`.
pub const BOT_SIGN_IN_MEMO: &str = "aiden.sign_in";
/// `BOT_SIGN_IN_SITE_MAX_CHARS`.
pub const BOT_SIGN_IN_SITE_MAX_CHARS: usize = 253;
/// `BOT_ACCESS_REQUEST_TOOL_NAME`.
pub const BOT_REQUEST_ACCESS_TOOL_NAME: &str = "request_access";
/// `BOT_ACCESS_WHY_MAX_CHARS`.
pub const BOT_ACCESS_WHY_MAX_CHARS: usize = 400;
/// `BOT_ACCESS_LABEL_MAX_CHARS`.
pub const BOT_ACCESS_LABEL_MAX_CHARS: usize = 120;
/// `BOT_ACCESS_PLACE_MAX_CHARS`.
pub const BOT_ACCESS_PLACE_MAX_CHARS: usize = 512;
/// `BOT_ACCESS_REQUEST_MEMO`.
pub const BOT_ACCESS_REQUEST_MEMO: &str = "aiden.access-request";
/// `BOT_RUN_SAVED_LOCATION_ID`.
pub const BOT_RUN_SAVED_LOCATION_ID: &str = "run.saved";
/// `BOT_RUN_SAVED_LOCATION_LABEL`.
pub const BOT_RUN_SAVED_LOCATION_LABEL: &str = "Folder approved in this task";
/// `BOT_RUN_ACCESS_MAX_AGE_MS`.
pub const BOT_RUN_ACCESS_MAX_AGE_MS: i64 = 60 * 60_000;

/// `BotHandoffKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BotHandoffKind {
    /// An action card.
    Action,
    /// A sign-in card.
    SignIn,
}

impl BotHandoffKind {
    /// Wire string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Action => "action",
            Self::SignIn => "sign_in",
        }
    }

    /// Parse a wire string.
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
    /// I'm done.
    Done,
    /// Skip.
    Skipped,
}

impl BotHandoffOutcome {
    /// Wire string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::Skipped => "skipped",
        }
    }

    /// Parse a wire string.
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
    /// The Bot's own `hand_off` / `sign_in` tool.
    Tool,
    /// A rule that handed the call to the person.
    Rule,
}

impl BotHandoffSource {
    /// Wire string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tool => "tool",
            Self::Rule => "rule",
        }
    }

    /// Parse a wire string.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "tool" => Some(Self::Tool),
            "rule" => Some(Self::Rule),
            _ => None,
        }
    }
}

/// `BotHandoffTarget`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BotHandoffTarget {
    /// The Bot's browser.
    Browser,
    /// The Bot's computer.
    Computer,
}

impl BotHandoffTarget {
    /// Wire string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Browser => "browser",
            Self::Computer => "computer",
        }
    }

    /// Parse a wire string.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "browser" => Some(Self::Browser),
            "computer" => Some(Self::Computer),
            _ => None,
        }
    }
}

/// `BotHandoffRule`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotHandoffRule {
    /// Rule id.
    pub id: String,
    /// Rule label.
    pub label: String,
}

/// `{ url }` for a card's Open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandoffOpenUrl {
    /// The https page.
    pub url: String,
}

/// `BotPendingHandoff`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotPendingHandoff {
    /// Bot id.
    pub bot_id: String,
    /// Durable wait id.
    pub wait_id: String,
    /// Tool call id.
    pub tool_call_id: String,
    /// Card kind.
    pub kind: BotHandoffKind,
    /// Card title after "Needs you: ".
    pub action: String,
    /// Why it needs the person.
    pub why: Option<String>,
    /// An https page that helps.
    pub open: Option<HandoffOpenUrl>,
    /// Sign-in origin.
    pub origin: Option<String>,
    /// Where the step happens.
    pub target: Option<BotHandoffTarget>,
    /// Source.
    pub source: BotHandoffSource,
    /// Rule, when `source == "rule"`.
    pub rule: Option<BotHandoffRule>,
    /// Explicit note-taking override (when `Some(false)`, never takes a note).
    pub takes_note: Option<bool>,
}

impl BotPendingHandoff {
    /// The public JSON shape (no signal, no empty optional fields).
    pub fn to_value(&self) -> Value {
        let mut out = serde_json::Map::new();
        out.insert("botId".into(), json!(self.bot_id));
        out.insert("waitId".into(), json!(self.wait_id));
        out.insert("toolCallId".into(), json!(self.tool_call_id));
        out.insert("kind".into(), json!(self.kind.as_str()));
        out.insert("action".into(), json!(self.action));
        if let Some(why) = &self.why {
            out.insert("why".into(), json!(why));
        }
        if let Some(open) = &self.open {
            out.insert("open".into(), json!({ "url": open.url }));
        }
        if let Some(origin) = &self.origin {
            out.insert("origin".into(), json!(origin));
        }
        if let Some(target) = self.target {
            out.insert("target".into(), json!(target.as_str()));
        }
        out.insert("source".into(), json!(self.source.as_str()));
        if let Some(rule) = &self.rule {
            out.insert("rule".into(), json!({ "id": rule.id, "label": rule.label }));
        }
        if let Some(takes_note) = self.takes_note {
            out.insert("takesNote".into(), json!(takes_note));
        }
        Value::Object(out)
    }
}

/// `BotHandoffAnswer`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotHandoffAnswer {
    /// Outcome.
    pub outcome: BotHandoffOutcome,
    /// What the person typed with their answer.
    pub note: Option<String>,
}

/// `BotHandoffResultDetails`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotHandoffResultDetails {
    /// Card kind.
    pub kind: BotHandoffKind,
    /// Outcome.
    pub outcome: BotHandoffOutcome,
    /// Action.
    pub action: String,
    /// Optional note.
    pub note: Option<String>,
    /// Sign-in origin.
    pub origin: Option<String>,
    /// Rule entries: the call the rule handed off.
    pub tool_call_id: Option<String>,
    /// Rule entries: the rule.
    pub rule: Option<BotHandoffRule>,
}

impl BotHandoffResultDetails {
    /// The JSON details object.
    pub fn to_value(&self) -> Value {
        let mut out = serde_json::Map::new();
        out.insert("kind".into(), json!(self.kind.as_str()));
        out.insert("outcome".into(), json!(self.outcome.as_str()));
        out.insert("action".into(), json!(self.action));
        if let Some(note) = &self.note {
            out.insert("note".into(), json!(note));
        }
        if let Some(origin) = &self.origin {
            out.insert("origin".into(), json!(origin));
        }
        if let Some(tool_call_id) = &self.tool_call_id {
            out.insert("toolCallId".into(), json!(tool_call_id));
        }
        if let Some(rule) = &self.rule {
            out.insert("rule".into(), json!({ "id": rule.id, "label": rule.label }));
        }
        Value::Object(out)
    }
}

/// `BOT_LOCKED_RULES` credential rule ids.
pub fn credential_rule_ids() -> &'static BTreeSet<&'static str> {
    static IDS: LazyLock<BTreeSet<&'static str>> = LazyLock::new(|| BTreeSet::from(["locked.credentials"]));
    &IDS
}

/// `botHandoffTakesNote`.
pub fn bot_handoff_takes_note(handoff: &BotPendingHandoff) -> bool {
    if handoff.takes_note == Some(false) {
        return false;
    }
    match &handoff.rule {
        None => true,
        Some(rule) => !credential_rule_ids().contains(rule.id.as_str()),
    }
}

/// `isBoundedBotText`: non-empty, at most `maximum` Unicode scalar values.
pub fn is_bounded_bot_text(value: &str, maximum: usize) -> bool {
    !value.is_empty() && value.chars().count() <= maximum
}

/// `normalizeBotHandoffAction`.
pub fn normalize_bot_handoff_action(text: &str) -> String {
    let clean = without_bot_handoff_controls(text);
    let collapsed = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.trim_end_matches(['.', '。']).trim_end().to_owned()
}

/// `isBotHandoffOpenUrl`: absolute `https:` URL with host, no credentials, no surrounding space,
/// at most 2,048 characters.
pub fn is_bot_handoff_open_url(url: &str) -> bool {
    if url.is_empty() || url.chars().count() > BOT_HANDOFF_URL_MAX_CHARS {
        return false;
    }
    if url.trim() != url {
        return false;
    }
    let Ok(parsed) = Url::parse(url) else {
        return false;
    };
    parsed.scheme() == "https"
        && parsed.host_str().is_some_and(|host| !host.is_empty())
        && parsed.username().is_empty()
        && parsed.password().is_none()
}

/// `isBotHandoffOrigin`: an https origin printed as `URL.origin`.
pub fn is_bot_handoff_origin(value: &str) -> bool {
    if !is_bot_handoff_open_url(value) {
        return false;
    }
    let Ok(parsed) = Url::parse(value) else {
        return false;
    };
    let host = parsed.host_str().unwrap_or("");
    let origin = match parsed.port() {
        Some(port) => format!("{}://{}:{}", parsed.scheme(), host, port),
        None => format!("{}://{}", parsed.scheme(), host),
    };
    origin == value
}

fn bounded_trimmed(value: &Value, maximum: usize) -> Option<String> {
    let text = value.as_str()?;
    if !is_bounded_bot_text(text, maximum) || text.trim().is_empty() {
        return None;
    }
    Some(text.to_owned())
}

fn parse_rule(value: Option<&Value>) -> Option<BotHandoffRule> {
    let object = value?.as_object()?;
    let id = object.get("id").and_then(|v| bounded_trimmed(v, 128))?;
    let label = object.get("label").and_then(|v| bounded_trimmed(v, 200))?;
    Some(BotHandoffRule { id, label })
}

/// `botHandoffAnswerOf`: exactly `{ outcome: "done" | "skipped", note? }`.
pub fn bot_handoff_answer_of(value: &Value) -> Option<BotHandoffAnswer> {
    let object = value.as_object()?;
    if object.keys().any(|key| key != "outcome" && key != "note") {
        return None;
    }
    let outcome = BotHandoffOutcome::parse(object.get("outcome")?.as_str()?)?;
    let note = match object.get("note") {
        None | Some(Value::Null) => None,
        Some(note) => {
            let text = note.as_str()?;
            if !is_bounded_bot_text(text, BOT_HANDOFF_NOTE_MAX_CHARS) || text.trim().is_empty() {
                return None;
            }
            Some(text.trim().to_owned())
        }
    };
    Some(BotHandoffAnswer { outcome, note })
}

/// `botHandoffResultOf`.
pub fn bot_handoff_result_of(value: &Value) -> Option<BotHandoffResultDetails> {
    let object = value.as_object()?;
    let kind = BotHandoffKind::parse(object.get("kind")?.as_str()?)?;
    let outcome = BotHandoffOutcome::parse(object.get("outcome")?.as_str()?)?;
    let action = object.get("action").and_then(|v| bounded_trimmed(v, BOT_HANDOFF_ACTION_MAX_CHARS))?;
    let note = match object.get("note") {
        None | Some(Value::Null) => None,
        Some(note) => Some(bounded_trimmed(note, BOT_HANDOFF_NOTE_MAX_CHARS)?),
    };
    let origin = match object.get("origin") {
        None | Some(Value::Null) => None,
        Some(origin) => {
            let origin = origin.as_str()?;
            if !is_bot_handoff_origin(origin) {
                return None;
            }
            Some(origin.to_owned())
        }
    };
    let tool_call_id = match object.get("toolCallId") {
        None | Some(Value::Null) => None,
        Some(value) => Some(bounded_trimmed(value, 256)?),
    };
    let rule = match object.get("rule") {
        None | Some(Value::Null) => None,
        Some(rule) => Some(parse_rule(Some(rule))?),
    };
    Some(BotHandoffResultDetails { kind, outcome, action, note, origin, tool_call_id, rule })
}

fn note_line(note: Option<&str>) -> String {
    match note {
        Some(note) if !note.trim().is_empty() => format!("\nTheir note: {}", note.trim()),
        _ => String::new(),
    }
}

/// `handoffDoneText`.
pub fn handoff_done_text(action: &str, note: Option<&str>) -> String {
    format!("The person says they did this: {action}. Check the result before continuing.{}", note_line(note))
}

/// `handoffSkippedText`.
pub fn handoff_skipped_text(action: &str, note: Option<&str>) -> String {
    format!(
        "The person chose not to do this: {action}. Do not try another way to do it; say what you will do instead.{}",
        note_line(note)
    )
}

/// `signInDoneText`.
pub fn sign_in_done_text(origin: &str, note: Option<&str>, target: BotHandoffTarget) -> String {
    let check = if target == BotHandoffTarget::Computer {
        "Check with a fresh computer capture"
    } else {
        "Check with browser_snapshot"
    };
    format!(
        "The person says they signed in to {origin}. {check}; never ask for or type their password.{}",
        note_line(note)
    )
}

/// `ruleHandoffDoneBlock`.
pub fn rule_handoff_done_block(summary: &str, note: Option<&str>) -> String {
    format!(
        "The person did this themselves: {}. Continue from there.{}",
        normalize_bot_handoff_action(summary),
        note_line(note)
    )
}

/// `ruleUnattendedBlock`.
pub fn rule_unattended_block(rule_label: &str) -> String {
    format!("This needs the person ({rule_label}). Tell them in your reply.")
}

/// `ruleAskUnattendedBlock`.
pub fn rule_ask_unattended_block(rule_label: &str) -> String {
    format!("This needs the person's OK ({rule_label}). Tell them in your reply.")
}

/// `BotPendingAccessRequest`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotPendingAccessRequest {
    /// Bot id.
    pub bot_id: String,
    /// Wait id.
    pub wait_id: String,
    /// Tool call id.
    pub tool_call_id: String,
    /// Target kind.
    pub target: BotAccessTarget,
    /// Label.
    pub label: String,
    /// Place.
    pub place: Option<String>,
    /// Why.
    pub why: String,
    /// Choices.
    pub choices: Vec<BotAccessChoice>,
    /// Repeat-approval count.
    pub approval_count: Option<u32>,
}

impl BotPendingAccessRequest {
    /// The public JSON shape.
    pub fn to_value(&self) -> Value {
        let mut out = serde_json::Map::new();
        out.insert("botId".into(), json!(self.bot_id));
        out.insert("waitId".into(), json!(self.wait_id));
        out.insert("toolCallId".into(), json!(self.tool_call_id));
        out.insert("target".into(), json!(self.target_str()));
        out.insert("label".into(), json!(self.label));
        if let Some(place) = &self.place {
            out.insert("place".into(), json!(place));
        }
        out.insert("why".into(), json!(self.why));
        out.insert("choices".into(), json!(self.choices.iter().map(|choice| choice_str(*choice)).collect::<Vec<_>>()));
        if let Some(count) = self.approval_count {
            out.insert("approvalCount".into(), json!(count));
        }
        Value::Object(out)
    }

    /// `"folder"` or `"whole_mac"`.
    pub fn target_str(&self) -> &'static str {
        match self.target {
            BotAccessTarget::Folder => "folder",
            BotAccessTarget::WholeMac => "whole_mac",
        }
    }
}

/// The wire string of a Bot access choice.
pub fn choice_str(choice: BotAccessChoice) -> &'static str {
    match choice {
        BotAccessChoice::Once => "once",
        BotAccessChoice::Always => "always",
        BotAccessChoice::NotNow => "not_now",
    }
}

/// Parse a Bot access choice.
pub fn parse_bot_access_choice(value: &Value) -> Option<BotAccessChoice> {
    match value.as_str()? {
        "once" => Some(BotAccessChoice::Once),
        "always" => Some(BotAccessChoice::Always),
        "not_now" => Some(BotAccessChoice::NotNow),
        _ => None,
    }
}

/// `botWholeComputerLabel`.
pub fn bot_whole_computer_label() -> &'static str {
    if cfg!(target_os = "macos") { "your whole Mac" } else { "your whole computer" }
}

/// `isBotWholeComputerLabel`.
pub fn is_bot_whole_computer_label(label: &str) -> bool {
    label == "your whole Mac" || label == "your whole computer"
}

fn clean_text(value: &Value, maximum: usize) -> Option<String> {
    let text = value.as_str()?;
    let clean = without_bot_handoff_controls(text);
    let trimmed = clean.trim();
    if trimmed.is_empty() || !is_bounded_bot_text(trimmed, maximum) {
        return None;
    }
    Some(trimmed.to_owned())
}

/// `botPendingAccessRequestOf`: validate a public access request card.
pub fn bot_pending_access_request_of(value: &Value) -> Option<BotPendingAccessRequest> {
    let object = value.as_object()?;
    const ALLOWED: [&str; 9] =
        ["botId", "waitId", "toolCallId", "target", "label", "place", "why", "choices", "approvalCount"];
    if object.keys().any(|key| !ALLOWED.contains(&key.as_str())) {
        return None;
    }
    let bot_id = clean_text(object.get("botId")?, 128)?;
    let tool_call_id = clean_text(object.get("toolCallId")?, 256)?;
    let wait_id = object.get("waitId")?.as_str()?;
    let valid_wait = wait_id.len() <= 64
        && !wait_id.is_empty()
        && wait_id.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-');
    if !valid_wait {
        return None;
    }
    let target = match object.get("target")?.as_str()? {
        "folder" => BotAccessTarget::Folder,
        "whole_mac" => BotAccessTarget::WholeMac,
        _ => return None,
    };
    let label = clean_text(object.get("label")?, BOT_ACCESS_LABEL_MAX_CHARS)?;
    let why = clean_text(object.get("why")?, BOT_ACCESS_WHY_MAX_CHARS)?;
    let place_value = object.get("place");
    let place = match place_value {
        None | Some(Value::Null) => None,
        Some(value) => Some(clean_text(value, BOT_ACCESS_PLACE_MAX_CHARS)?),
    };
    if target == BotAccessTarget::WholeMac
        && (place_value.is_some_and(|value| !value.is_null()) || !is_bot_whole_computer_label(&label))
    {
        return None;
    }
    if let Some(place) = &place
        && !(place == "~" || place.starts_with("~/") || place.starts_with('/'))
    {
        return None;
    }
    let supplied = object.get("choices")?.as_array()?;
    let always_offered = supplied.iter().any(|choice| choice.as_str() == Some("always"));
    let choices = bot_access_choices_for(target, always_offered);
    let supplied: Vec<BotAccessChoice> = supplied.iter().map(parse_bot_access_choice).collect::<Option<Vec<_>>>()?;
    if supplied != choices {
        return None;
    }
    let approval_count = match object.get("approvalCount") {
        None | Some(Value::Null) => None,
        Some(value) => {
            let number = value.as_f64()?;
            if target != BotAccessTarget::Folder
                || !choices.contains(&BotAccessChoice::Always)
                || number.fract() != 0.0
                || !(3.0..=20.0).contains(&number)
            {
                return None;
            }
            Some(number as u32)
        }
    };
    Some(BotPendingAccessRequest {
        bot_id,
        wait_id: wait_id.to_owned(),
        tool_call_id,
        target,
        label,
        place,
        why,
        choices,
        approval_count,
    })
}

/// `botAccessAuthorizationOf`.
pub fn bot_access_authorization_of(value: &Value) -> Option<BotAccessAuthorization> {
    aiden_bots::plans::model::bot_access_authorization_of(value)
}
