//! Plain-language rules for a Bot (plan §6): `renderer/shared/bot-rules.ts`.
//!
//! Rules only make a Bot stricter. Locked rules are code constants, built-in rules can switch
//! between Ask first and Hand off to me, and custom rules are the person's own words.

use aiden_json::{Object, Value};

use super::computer_noun::{local_computer_noun_str, runtime_computer_platform};
use super::util::collapse_js_whitespace;

/// `BOT_ACTION_CLASSES`.
pub const BOT_ACTION_CLASSES: [BotActionClass; 7] = [
    BotActionClass::Credentials,
    BotActionClass::Money,
    BotActionClass::Purchase,
    BotActionClass::Communicate,
    BotActionClass::Delete,
    BotActionClass::Publish,
    BotActionClass::Install,
];

/// `BotActionClass`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum BotActionClass {
    /// Enter a password or 2FA code, or change account security.
    Credentials,
    /// Move money or enter card details.
    Money,
    /// Make a purchase or booking.
    Purchase,
    /// Send a message or email to someone.
    Communicate,
    /// Permanently delete something.
    Delete,
    /// Post or publish something publicly.
    Publish,
    /// Install software on the person's computer.
    Install,
}

impl BotActionClass {
    /// The TS string value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Credentials => "credentials",
            Self::Money => "money",
            Self::Purchase => "purchase",
            Self::Communicate => "communicate",
            Self::Delete => "delete",
            Self::Publish => "publish",
            Self::Install => "install",
        }
    }

    /// Parse a TS string value.
    pub fn parse(value: &str) -> Option<Self> {
        BOT_ACTION_CLASSES.into_iter().find(|class| class.as_str() == value)
    }
}

/// `BotRuleBehavior`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BotRuleBehavior {
    /// `"ask"`: ask first.
    Ask,
    /// `"hand_off"`: hand off to the person.
    HandOff,
}

impl BotRuleBehavior {
    /// The TS string value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::HandOff => "hand_off",
        }
    }

    /// Parse a TS string value.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "ask" => Some(Self::Ask),
            "hand_off" => Some(Self::HandOff),
            _ => None,
        }
    }
}

/// `BotBaseline`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BotBaseline {
    /// Allowed without a rule.
    Allowed,
    /// Ask first without a rule.
    Ask,
}

/// `BotRuled`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum BotRuled {
    /// Allowed.
    Allowed,
    /// Ask first.
    Ask,
    /// Hand off to the person.
    HandOff,
}

impl BotRuled {
    /// The TS string value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Allowed => "allowed",
            Self::Ask => "ask",
            Self::HandOff => "hand_off",
        }
    }

    /// `BOT_RULED_RANK`.
    pub const fn rank(self) -> u8 {
        match self {
            Self::Allowed => 0,
            Self::Ask => 1,
            Self::HandOff => 2,
        }
    }
}

/// `BotRule`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotRule {
    /// Rule id (`locked.*`, `default.*` or `custom.<uuid>`).
    pub id: String,
    /// Built-in (locked or not) rules.
    pub action_class: Option<BotActionClass>,
    /// Custom rules: the person's words.
    pub text: Option<String>,
    /// What the rule asks for.
    pub behavior: BotRuleBehavior,
    /// Locked rules come from code and can't be changed.
    pub locked: bool,
}

impl BotRule {
    /// The TS JSON shape, omitting absent optional fields.
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("id", Value::from(self.id.as_str()));
        if let Some(action_class) = self.action_class {
            out.insert("actionClass", Value::from(action_class.as_str()));
        }
        if let Some(text) = &self.text {
            out.insert("text", Value::from(text.as_str()));
        }
        out.insert("behavior", Value::from(self.behavior.as_str()));
        out.insert("locked", Value::Bool(self.locked));
        Value::Object(out)
    }
}

/// `BOT_RULE_TEXT_MAX_CHARS`.
pub const BOT_RULE_TEXT_MAX_CHARS: usize = 120;
/// `BOT_CUSTOM_RULES_MAX`.
pub const BOT_CUSTOM_RULES_MAX: usize = 20;

/// `BOT_CUSTOM_RULE_ID_PATTERN.test(value)`: `custom.` and a lowercase UUID.
pub fn is_bot_custom_rule_id(value: &str) -> bool {
    let Some(rest) = value.strip_prefix("custom.") else { return false };
    let bytes = rest.as_bytes();
    let groups = [8usize, 4, 4, 4, 12];
    let expected_length: usize = groups.iter().sum::<usize>() + groups.len() - 1;
    if bytes.len() != expected_length {
        return false;
    }
    let mut index = 0;
    for (position, length) in groups.iter().enumerate() {
        if position > 0 {
            if bytes[index] != b'-' {
                return false;
            }
            index += 1;
        }
        if !bytes[index..index + length].iter().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(byte)) {
            return false;
        }
        index += length;
    }
    true
}

fn rule(action_class: BotActionClass, behavior: BotRuleBehavior, locked: bool) -> BotRule {
    BotRule {
        id: format!("{}.{}", if locked { "locked" } else { "default" }, action_class.as_str()),
        action_class: Some(action_class),
        text: None,
        behavior,
        locked,
    }
}

/// `BOT_LOCKED_RULES`: always hand these to the person.
pub fn bot_locked_rules() -> Vec<BotRule> {
    vec![
        rule(BotActionClass::Credentials, BotRuleBehavior::HandOff, true),
        rule(BotActionClass::Money, BotRuleBehavior::HandOff, true),
    ]
}

/// `BOT_DEFAULT_RULES`: built-in rules every Bot starts with.
pub fn bot_default_rules() -> Vec<BotRule> {
    vec![
        rule(BotActionClass::Purchase, BotRuleBehavior::Ask, false),
        rule(BotActionClass::Communicate, BotRuleBehavior::Ask, false),
        rule(BotActionClass::Publish, BotRuleBehavior::Ask, false),
        rule(BotActionClass::Delete, BotRuleBehavior::Ask, false),
        rule(BotActionClass::Install, BotRuleBehavior::Ask, false),
    ]
}

/// `BOT_CHANGEABLE_ACTION_CLASSES`.
pub const BOT_CHANGEABLE_ACTION_CLASSES: [BotActionClass; 5] = [
    BotActionClass::Purchase,
    BotActionClass::Communicate,
    BotActionClass::Publish,
    BotActionClass::Delete,
    BotActionClass::Install,
];

/// The credential rule ids that never take a note.
pub fn credential_rule_ids() -> &'static [&'static str] {
    &["locked.credentials"]
}

/// `isBotRuleBehavior`.
pub fn is_bot_rule_behavior(value: &Value) -> bool {
    value.as_str().and_then(BotRuleBehavior::parse).is_some()
}

/// `normalizeBotRuleText`: collapse whitespace and drop trailing full stops.
pub fn normalize_bot_rule_text(text: &str) -> String {
    let collapsed = collapse_js_whitespace(text);
    let trimmed = collapsed.trim_end_matches(['.', '\u{3002}']);
    trimmed.trim_end().to_owned()
}

/// `botRuleLabel`: the rule as its cards name it.
pub fn bot_rule_label(action_class: Option<BotActionClass>, text: Option<&str>, platform: Option<&str>) -> String {
    if action_class == Some(BotActionClass::Install) {
        return format!("Install software on your {}", local_computer_noun_str(platform));
    }
    match action_class {
        Some(BotActionClass::Credentials) => "Enter a password or 2FA code, or change account security".to_owned(),
        Some(BotActionClass::Money) => "Move money or enter card details".to_owned(),
        Some(BotActionClass::Purchase) => "Make a purchase or booking".to_owned(),
        Some(BotActionClass::Communicate) => "Send a message or email to someone".to_owned(),
        Some(BotActionClass::Publish) => "Post or publish something publicly".to_owned(),
        Some(BotActionClass::Delete) => "Permanently delete something".to_owned(),
        Some(BotActionClass::Install) => unreachable!("handled above"),
        None => {
            let normalized = normalize_bot_rule_text(text.unwrap_or(""));
            if normalized.is_empty() {
                "Your rule".to_owned()
            } else {
                let mut chars = normalized.chars();
                let first = chars.next().unwrap_or('Y');
                format!("{}{}", first.to_uppercase(), chars.as_str())
            }
        }
    }
}

/// `botRuleLabel` using the runtime platform.
pub fn bot_rule_label_runtime(rule: &BotRule) -> String {
    bot_rule_label(rule.action_class, rule.text.as_deref(), runtime_computer_platform())
}

/// `botRuleBehaviorLabel`.
pub fn bot_rule_behavior_label(behavior: BotRuleBehavior) -> &'static str {
    match behavior {
        BotRuleBehavior::HandOff => "Hand off to me",
        BotRuleBehavior::Ask => "Ask first",
    }
}

/// `BotRulesView`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotRulesView {
    /// The Bot id.
    pub bot_id: String,
    /// Revision, 0 until the first edit.
    pub revision: u32,
    /// The rules.
    pub rules: Vec<BotRule>,
    /// The saved rules file doesn't parse.
    pub unreadable: bool,
}

impl BotRulesView {
    /// The TS JSON shape.
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("botId", Value::from(self.bot_id.as_str()));
        out.insert("revision", Value::from(f64::from(self.revision)));
        out.insert("rules", Value::Array(self.rules.iter().map(BotRule::to_value).collect()));
        if self.unreadable {
            out.insert("unreadable", Value::Bool(true));
        }
        Value::Object(out)
    }
}

/// `BotRuleRefusal`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BotRuleRefusal {
    /// The rules changed somewhere else.
    Stale,
    /// The rule is locked.
    Locked,
    /// The text or behavior is invalid.
    Invalid,
    /// The custom-rule limit is reached.
    Limit,
    /// The rule was already removed.
    NotFound,
}

/// `defaultBotRules`: fresh copies of the locked and built-in rules.
pub fn default_bot_rules() -> Vec<BotRule> {
    let mut rules = bot_locked_rules();
    rules.extend(bot_default_rules());
    rules
}

/// `defaultBotRulesView`.
pub fn default_bot_rules_view(bot_id: &str) -> BotRulesView {
    BotRulesView { bot_id: bot_id.to_owned(), revision: 0, rules: default_bot_rules(), unreadable: false }
}

/// `botRuleRefusalText`: what the editor says when an edit is refused.
pub fn bot_rule_refusal_text(reason: BotRuleRefusal) -> String {
    match reason {
        BotRuleRefusal::Stale => "These rules changed somewhere else. Here they are now; try again.".to_owned(),
        BotRuleRefusal::Locked => "That rule is always on and can’t be changed.".to_owned(),
        BotRuleRefusal::Limit => {
            format!("A Bot can have up to {BOT_CUSTOM_RULES_MAX} rules of your own. Delete one first.")
        }
        BotRuleRefusal::NotFound => "That rule was already removed.".to_owned(),
        BotRuleRefusal::Invalid => format!(
            "Describe the action in a few words, like “book a flight”, in up to {BOT_RULE_TEXT_MAX_CHARS} characters."
        ),
    }
}

/// `BOT_RULE_CHANNELS`.
pub const BOT_RULE_CHANNELS_GET: &str = "bots:rules:get";
/// `BOT_RULE_CHANNELS.update`.
pub const BOT_RULE_CHANNELS_UPDATE: &str = "bots:rules:update";

/// `botRoutinesGoAhead`.
pub fn bot_routines_go_ahead(settings: Option<&Value>) -> bool {
    settings.and_then(|s| s.get("botRoutinesGoAhead")).and_then(Value::as_bool) == Some(true)
}
