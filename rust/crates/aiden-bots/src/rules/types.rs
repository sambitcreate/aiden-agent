//! Shared Bot rules model: `renderer/shared/bot-rules.ts`.

use serde::{Deserialize, Serialize};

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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotActionClass {
    /// Entering credentials.
    Credentials,
    /// Moving money or card details.
    Money,
    /// Purchases and bookings.
    Purchase,
    /// Communicating with others.
    Communicate,
    /// Deleting things.
    Delete,
    /// Publishing publicly.
    Publish,
    /// Installing software.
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
        Some(match value {
            "credentials" => Self::Credentials,
            "money" => Self::Money,
            "purchase" => Self::Purchase,
            "communicate" => Self::Communicate,
            "delete" => Self::Delete,
            "publish" => Self::Publish,
            "install" => Self::Install,
            _ => return None,
        })
    }
}

/// `BotRuleBehavior`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotRuleBehavior {
    /// Ask first.
    Ask,
    /// Hand off to the person.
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
}

/// `BOT_RULED_RANK`.
pub const fn bot_ruled_rank(ruled: BotRuled) -> u8 {
    match ruled {
        BotRuled::Allowed => 0,
        BotRuled::Ask => 1,
        BotRuled::HandOff => 2,
    }
}

/// `BotRule`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRule {
    /// Rule id (`locked.*`, `default.*`, or `custom.<uuid>`).
    pub id: String,
    /// Built-in action class.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action_class: Option<BotActionClass>,
    /// Custom rule text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// What the rule asks for.
    pub behavior: BotRuleBehavior,
    /// Locked rules come from code and cannot be changed.
    pub locked: bool,
}

/// `BOT_RULE_TEXT_MAX_CHARS`.
pub const BOT_RULE_TEXT_MAX_CHARS: usize = 120;
/// `BOT_CUSTOM_RULES_MAX`.
pub const BOT_CUSTOM_RULES_MAX: usize = 20;

/// `BOT_CUSTOM_RULE_ID_PATTERN`: `custom.` and a lowercase hyphenated UUID.
pub fn is_bot_custom_rule_id(value: &str) -> bool {
    let Some(rest) = value.strip_prefix("custom.") else {
        return false;
    };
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

fn built_in(action_class: BotActionClass, behavior: BotRuleBehavior, locked: bool) -> BotRule {
    BotRule {
        id: format!("{}.{}", if locked { "locked" } else { "default" }, action_class.as_str()),
        action_class: Some(action_class),
        text: None,
        behavior,
        locked,
    }
}

/// `BOT_LOCKED_RULES`.
pub fn bot_locked_rules() -> Vec<BotRule> {
    vec![
        built_in(BotActionClass::Credentials, BotRuleBehavior::HandOff, true),
        built_in(BotActionClass::Money, BotRuleBehavior::HandOff, true),
    ]
}

/// `BOT_DEFAULT_RULES`.
pub fn bot_default_rules() -> Vec<BotRule> {
    vec![
        built_in(BotActionClass::Purchase, BotRuleBehavior::Ask, false),
        built_in(BotActionClass::Communicate, BotRuleBehavior::Ask, false),
        built_in(BotActionClass::Publish, BotRuleBehavior::Ask, false),
        built_in(BotActionClass::Delete, BotRuleBehavior::Ask, false),
        built_in(BotActionClass::Install, BotRuleBehavior::Ask, false),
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

/// `isBotRuleBehavior`.
pub fn is_bot_rule_behavior(value: &str) -> bool {
    BotRuleBehavior::parse(value).is_some()
}

/// `normalizeBotRuleText`: collapse whitespace and drop trailing full stops.
pub fn normalize_bot_rule_text(text: &str) -> String {
    let collapsed: String = {
        let mut out = String::with_capacity(text.len());
        let mut in_space = false;
        for ch in text.chars() {
            if ch.is_whitespace() {
                if !in_space {
                    out.push(' ');
                    in_space = true;
                }
            } else {
                out.push(ch);
                in_space = false;
            }
        }
        out.trim().to_owned()
    };
    let trimmed = collapsed.trim_end_matches(['.', '。']);
    trimmed.trim_end().to_owned()
}

/// `localComputerNoun`.
pub fn local_computer_noun(platform: Option<&str>) -> &'static str {
    if platform == Some("darwin") { "Mac" } else { "computer" }
}

/// `botRuleLabel`.
pub fn bot_rule_label(action_class: Option<BotActionClass>, text: Option<&str>, platform: Option<&str>) -> String {
    match action_class {
        Some(BotActionClass::Install) => format!("Install software on your {}", local_computer_noun(platform)),
        Some(BotActionClass::Credentials) => "Enter a password or 2FA code, or change account security".to_owned(),
        Some(BotActionClass::Money) => "Move money or enter card details".to_owned(),
        Some(BotActionClass::Purchase) => "Make a purchase or booking".to_owned(),
        Some(BotActionClass::Communicate) => "Send a message or email to someone".to_owned(),
        Some(BotActionClass::Publish) => "Post or publish something publicly".to_owned(),
        Some(BotActionClass::Delete) => "Permanently delete something".to_owned(),
        None => {
            let normalized = normalize_bot_rule_text(text.unwrap_or(""));
            if normalized.is_empty() {
                "Your rule".to_owned()
            } else {
                let mut chars = normalized.chars();
                match chars.next() {
                    Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                    None => "Your rule".to_owned(),
                }
            }
        }
    }
}

/// `botRuleBehaviorLabel`.
pub fn bot_rule_behavior_label(behavior: BotRuleBehavior) -> &'static str {
    match behavior {
        BotRuleBehavior::HandOff => "Hand off to me",
        BotRuleBehavior::Ask => "Ask first",
    }
}

/// `BotRulesView`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRulesView {
    /// The Bot id.
    pub bot_id: String,
    /// Revision, 0 until the first edit.
    pub revision: i64,
    /// The rules.
    pub rules: Vec<BotRule>,
    /// The saved rules file doesn't parse.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unreadable: Option<bool>,
}

/// `BotRuleChange`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BotRuleChange {
    /// Built-in, non-locked rules only.
    SetBehavior {
        /// Rule id.
        #[serde(rename = "ruleId")]
        rule_id: String,
        /// New behavior.
        behavior: BotRuleBehavior,
    },
    /// Add a custom rule.
    AddCustom {
        /// Rule text.
        text: String,
        /// Behavior.
        behavior: BotRuleBehavior,
    },
    /// Edit a custom rule.
    EditCustom {
        /// Rule id.
        #[serde(rename = "ruleId")]
        rule_id: String,
        /// New text.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        /// New behavior.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        behavior: Option<BotRuleBehavior>,
    },
    /// Remove a custom rule.
    RemoveCustom {
        /// Rule id.
        #[serde(rename = "ruleId")]
        rule_id: String,
    },
}

/// `BotRuleRefusal`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotRuleRefusal {
    /// Stale revision.
    Stale,
    /// Locked rule.
    Locked,
    /// Invalid input.
    Invalid,
    /// At the custom rule limit.
    Limit,
    /// Rule not found.
    NotFound,
}

/// `BotRulesUpdateResult`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRulesUpdateResult {
    /// Whether the edit succeeded.
    pub ok: bool,
    /// The refusal reason when refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<BotRuleRefusal>,
    /// The current view.
    pub view: BotRulesView,
}

/// `BotRulesUpdateInput`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRulesUpdateInput {
    /// The Bot id.
    pub bot_id: String,
    /// The view revision the edit was made against.
    pub revision: i64,
    /// The change.
    pub change: BotRuleChange,
}

/// `defaultBotRules`.
pub fn default_bot_rules() -> Vec<BotRule> {
    let mut rules = bot_locked_rules();
    rules.extend(bot_default_rules());
    rules
}

/// `defaultBotRulesView`.
pub fn default_bot_rules_view(bot_id: &str) -> BotRulesView {
    BotRulesView { bot_id: bot_id.to_owned(), revision: 0, rules: default_bot_rules(), unreadable: None }
}

/// `botRuleRefusalText`.
pub fn bot_rule_refusal_text(reason: BotRuleRefusal) -> String {
    match reason {
        BotRuleRefusal::Stale => "These rules changed somewhere else. Here they are now; try again.".to_owned(),
        BotRuleRefusal::Locked => "That rule is always on and can’t be changed.".to_owned(),
        BotRuleRefusal::Limit => {
            format!("A Bot can have up to {BOT_CUSTOM_RULES_MAX} rules of your own. Delete one first.")
        }
        BotRuleRefusal::NotFound => "That rule was already removed.".to_owned(),
        BotRuleRefusal::Invalid => {
            format!(
                "Describe the action in a few words, like “book a flight”, in up to {BOT_RULE_TEXT_MAX_CHARS} characters."
            )
        }
    }
}

/// `botRoutinesGoAhead`.
pub fn bot_routines_go_ahead(value: Option<&serde_json::Value>) -> bool {
    value.and_then(|v| v.get("botRoutinesGoAhead")).and_then(serde_json::Value::as_bool) == Some(true)
}
