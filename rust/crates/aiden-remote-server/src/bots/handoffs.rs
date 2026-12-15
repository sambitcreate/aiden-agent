//! Port of `main/services/aiden-remote-bot-handoffs.ts` (contract revision 37/40/43).
//!
//! Pure audience projections for Bot hand-offs and pause state: holders of `bot:handoffs`
//! receive structured hand-off cards and `paused` state; legacy devices receive `unavailable`
//! and a single assistant notice line.

use aiden_bots::rules::types::{BotActionClass, bot_locked_rules};
use aiden_json::{Object, Value, json};
use aiden_remote_proto::bot::session::parse_bot_handoff;
use aiden_remote_proto::bot::{is_bot_handoff_open_url, normalize_bot_handoff_action};
use aiden_shared::js::{is_js_whitespace, trim};

/// Whether a device holds `bot:handoffs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BotHandoffAudience {
    /// True when the device negotiated `bot:handoffs`.
    pub handoffs: bool,
}

/// Legacy audience (no `bot:handoffs`).
pub const LEGACY_AUDIENCE: BotHandoffAudience = BotHandoffAudience { handoffs: false };

/// Pending hand-off prompt from the host bridge (`BotPendingHandoff`).
#[derive(Debug, Clone)]
pub struct BotPendingHandoff {
    /// Owning Bot id.
    pub bot_id: String,
    /// Wait id.
    pub wait_id: String,
    /// Tool call id.
    pub tool_call_id: String,
    /// `"sign_in"` or `"action"`.
    pub kind: String,
    /// Short action description.
    pub action: String,
    /// Optional reason.
    pub why: Option<String>,
    /// Optional URL to open.
    pub open_url: Option<String>,
    /// `"tool"` or `"rule"`.
    pub source: String,
    /// The rule that opened the card, when `source` is `"rule"`.
    pub rule_id: Option<String>,
    /// `Some(false)` on a paired computer's card, which names no rule.
    pub takes_note: Option<bool>,
    /// Optional target (`"browser"` or `"computer"`).
    pub target: Option<String>,
}

/// Wire id of a legacy device's notice for one waiting hand-off.
#[must_use]
pub fn legacy_handoff_notice_id(wait_id: &str) -> String {
    format!("handoff-notice:{wait_id}")
}

/// `botHandoffTakesNote`: a card a password-or-code rule opened takes no typed note, so a password
/// can never reach the Bot as one.
#[must_use]
pub fn bot_handoff_takes_note(prompt: &BotPendingHandoff) -> bool {
    prompt.takes_note != Some(false)
        && prompt.rule_id.as_deref().is_none_or(|id| {
            !bot_locked_rules()
                .iter()
                .any(|rule| rule.action_class == Some(BotActionClass::Credentials) && rule.id == id)
        })
}

/// `cardPage`: a card's page in the one form every client reads. The WHATWG parser also accepts forms
/// the phones refuse (`https:host`, an empty user name, a tab inside), so a page goes out as that
/// parser prints it; one already in that form, or a bare origin, goes as it is.
fn card_page(raw: &str) -> Option<String> {
    if !is_bot_handoff_open_url(raw) {
        return None;
    }
    let parsed = url::Url::parse(raw).ok()?;
    let printed = parsed.as_str();
    if printed == raw || printed.strip_suffix('/') == Some(raw) {
        return Some(raw.to_owned());
    }
    is_bot_handoff_open_url(printed).then(|| printed.to_owned())
}

/// `toRemoteBotHandoff`.
pub fn to_remote_bot_handoff(prompt: &BotPendingHandoff) -> Result<Value, aiden_remote_proto::ProtoError> {
    let on_mac = prompt.kind == "action" && prompt.target.is_some();
    let url = if prompt.source == "rule" || on_mac { None } else { prompt.open_url.as_deref().and_then(card_page) };
    let why = prompt.why.as_deref().filter(|why| !trim(why).is_empty());
    let mut obj = Object::new();
    obj.insert("waitId", prompt.wait_id.as_str().into());
    obj.insert("kind", prompt.kind.as_str().into());
    obj.insert("action", prompt.action.as_str().into());
    if let Some(w) = why {
        obj.insert("why", w.into());
    }
    if let Some(u) = url {
        obj.insert("open", json!({ "url": u }));
    }
    if !bot_handoff_takes_note(prompt) {
        obj.insert("takesNote", false.into());
    }
    if on_mac {
        obj.insert("onMac", true.into());
    }
    parse_bot_handoff(&Value::Object(obj))
}

/// `legacyHandoffNotice`: one assistant line with no `createdAt`.
#[must_use]
pub fn legacy_handoff_notice(bot_name: &str, prompt: &BotPendingHandoff) -> Value {
    let collapsed: String =
        bot_name.split(is_js_whitespace).filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ");
    let name = if collapsed.is_empty() { "Your Bot" } else { collapsed.as_str() };
    json!({
        "type": "message",
        "id": legacy_handoff_notice_id(&prompt.wait_id),
        "role": "assistant",
        "text": format!("{name} needs you on your computer: {}", normalize_bot_handoff_action(&prompt.action)),
    })
}

/// `stateViewForAudience`: a person's pause is `unavailable` without `bot:handoffs`.
#[must_use]
pub fn state_view_for_audience(view: &Value, audience: BotHandoffAudience) -> Value {
    if audience.handoffs || view.get("state").and_then(Value::as_str) != Some("paused") {
        return view.clone();
    }
    json!({ "state": "unavailable", "interrupted": false })
}

/// `projectBotSummaryForAudience`.
#[must_use]
pub fn project_bot_summary_for_audience(summary: &Value, audience: BotHandoffAudience) -> Value {
    let Some(obj) = summary.as_object() else {
        return summary.clone();
    };
    let paused = obj.get("paused").and_then(Value::as_bool) == Some(true);
    let mut rest = obj.clone();
    rest.remove("paused");
    if audience.handoffs {
        if paused {
            rest.insert("paused", true.into());
        }
        return Value::Object(rest);
    }
    if rest.get("sessionState").and_then(Value::as_str) == Some("paused") {
        rest.insert("sessionState", "unavailable".into());
    }
    Value::Object(rest)
}

/// `projectBotDetailForAudience`.
#[must_use]
pub fn project_bot_detail_for_audience(detail: &Value, audience: BotHandoffAudience) -> Value {
    let Some(obj) = detail.as_object() else {
        return detail.clone();
    };
    let paused = obj.get("paused").and_then(Value::as_bool) == Some(true);
    let mut rest = obj.clone();
    rest.remove("paused");
    if audience.handoffs {
        rest.insert("paused", paused.into());
        return Value::Object(rest);
    }
    if rest.get("sessionState").and_then(Value::as_str) == Some("paused") {
        rest.insert("sessionState", "unavailable".into());
    }
    Value::Object(rest)
}
