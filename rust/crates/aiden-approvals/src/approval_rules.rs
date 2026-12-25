//! Ports renderer/shared/approval-rules.ts
//!
//! The rules page's rules and their resolution: which Settings → Approvals rule decides an
//! action. Block wins, else the most specific rule (site > tool > connector); at equal
//! specificity a rule owned by the workspace or Bot beats one for the whole Mac, then the
//! stricter one. The stored document is read strictly: a bad or duplicate rule is dropped, never
//! the file, and words never allow.
//!
//! The page's store, its file and rows live in [`crate::rules_page`].

use std::collections::{HashMap, HashSet};

use aiden_json::guards::has_exact_keys;
use aiden_json::{Object, Value};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::js_date::canonical_iso;
use crate::text::{js_trim, utf16_len};

/// `APPROVAL_RULE_DECISIONS`.
pub const APPROVAL_RULE_DECISIONS: [ApprovalRuleDecision; 3] =
    [ApprovalRuleDecision::Allow, ApprovalRuleDecision::Ask, ApprovalRuleDecision::Block];

/// `APPROVAL_RULE_DECISION_LABELS`.
pub fn approval_rule_decision_label(decision: ApprovalRuleDecision) -> &'static str {
    match decision {
        ApprovalRuleDecision::Allow => "Allow",
        ApprovalRuleDecision::Ask => "Ask",
        ApprovalRuleDecision::Block => "Block",
    }
}

/// `ApprovalRuleDecision`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ApprovalRuleDecision {
    /// Always allow.
    Allow,
    /// Always ask.
    Ask,
    /// Blocked.
    Block,
}

impl ApprovalRuleDecision {
    fn strictness(self) -> u8 {
        match self {
            Self::Allow => 0,
            Self::Ask => 1,
            Self::Block => 2,
        }
    }

    /// The stored spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Ask => "ask",
            Self::Block => "block",
        }
    }
}

/// `parseApprovalRuleDecision`.
pub fn parse_approval_rule_decision(value: &Value) -> Option<ApprovalRuleDecision> {
    match value.as_str()? {
        "allow" => Some(ApprovalRuleDecision::Allow),
        "ask" => Some(ApprovalRuleDecision::Ask),
        "block" => Some(ApprovalRuleDecision::Block),
        _ => None,
    }
}

/// What a rule is about.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ApprovalRuleTarget {
    /// One of Aiden's own tools, by name.
    Tool {
        /// Tool name.
        tool: String,
    },
    /// Every tool of one connected app.
    Connector {
        /// MCP server id.
        server_id: String,
    },
    /// One tool of one connected app.
    ConnectorTool {
        /// MCP server id.
        server_id: String,
        /// The app's own tool name.
        tool: String,
    },
    /// One website and its subdomains.
    Site {
        /// Normalized host.
        host: String,
    },
    /// Natural-language words (Bots only; never resolved here).
    Text {
        /// The words.
        text: String,
    },
}

impl ApprovalRuleTarget {
    /// The target's `kind`.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Tool { .. } => "tool",
            Self::Connector { .. } => "connector",
            Self::ConnectorTool { .. } => "connector-tool",
            Self::Site { .. } => "site",
            Self::Text { .. } => "text",
        }
    }

    fn specificity(&self) -> u8 {
        match self {
            Self::Site { .. } => 3,
            Self::Tool { .. } | Self::ConnectorTool { .. } => 2,
            Self::Connector { .. } => 1,
            Self::Text { .. } => 0,
        }
    }

    fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("kind", Value::from(self.kind()));
        match self {
            Self::Tool { tool } => {
                out.insert("tool", Value::from(tool.as_str()));
            }
            Self::Connector { server_id } => {
                out.insert("serverId", Value::from(server_id.as_str()));
            }
            Self::ConnectorTool { server_id, tool } => {
                out.insert("serverId", Value::from(server_id.as_str()));
                out.insert("tool", Value::from(tool.as_str()));
            }
            Self::Site { host } => {
                out.insert("host", Value::from(host.as_str()));
            }
            Self::Text { text } => {
                out.insert("text", Value::from(text.as_str()));
            }
        }
        Value::Object(out)
    }
}

impl Serialize for ApprovalRuleTarget {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.to_value().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ApprovalRuleTarget {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        parse_approval_rule_target(&value).ok_or_else(|| serde::de::Error::custom("invalid approval rule target"))
    }
}

/// Whom a rule answers for.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ApprovalRuleOwner {
    /// The whole Mac.
    Mac,
    /// One workspace.
    Workspace {
        /// Workspace id.
        workspace_id: String,
    },
    /// A legacy Bot owner.
    Bot {
        /// Bot id.
        bot_id: String,
    },
}

impl ApprovalRuleOwner {
    /// The owner's `kind`.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Mac => "mac",
            Self::Workspace { .. } => "workspace",
            Self::Bot { .. } => "bot",
        }
    }

    fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("kind", Value::from(self.kind()));
        match self {
            Self::Mac => {}
            Self::Workspace { workspace_id } => {
                out.insert("workspaceId", Value::from(workspace_id.as_str()));
            }
            Self::Bot { bot_id } => {
                out.insert("botId", Value::from(bot_id.as_str()));
            }
        }
        Value::Object(out)
    }
}

impl Serialize for ApprovalRuleOwner {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.to_value().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ApprovalRuleOwner {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        parse_approval_rule_owner(&value).ok_or_else(|| serde::de::Error::custom("invalid approval rule owner"))
    }
}

/// `ApprovalRule`.
#[derive(Debug, Clone, PartialEq)]
pub struct ApprovalRule {
    /// Id.
    pub id: String,
    /// Target.
    pub target: ApprovalRuleTarget,
    /// Decision.
    pub decision: ApprovalRuleDecision,
    /// Owner.
    pub owner: ApprovalRuleOwner,
    /// "Do it myself" on an Always-ask natural-language rule.
    pub hand_off: bool,
    /// What the picker called the target when the rule was added.
    pub label: Option<String>,
    /// ISO creation time.
    pub created_at: String,
}

impl ApprovalRule {
    /// The rule as the stored JSON object (key order as the TS book writes it).
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("id", Value::from(self.id.as_str()));
        out.insert("target", self.target.to_value());
        out.insert("decision", Value::from(self.decision.as_str()));
        out.insert("owner", self.owner.to_value());
        if self.hand_off {
            out.insert("handOff", Value::Bool(true));
        }
        if let Some(label) = &self.label {
            out.insert("label", Value::from(label.as_str()));
        }
        out.insert("createdAt", Value::from(self.created_at.as_str()));
        Value::Object(out)
    }
}

impl Serialize for ApprovalRule {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.to_value().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ApprovalRule {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        parse_approval_rule(&value).ok_or_else(|| serde::de::Error::custom("invalid approval rule"))
    }
}

/// `ApprovalRulesDocument`.
#[derive(Debug, Clone, PartialEq)]
pub struct ApprovalRulesDocument {
    /// Always 1.
    pub version: u8,
    /// The rules.
    pub rules: Vec<ApprovalRule>,
}

impl ApprovalRulesDocument {
    /// The stored JSON (key order as the TS book writes it).
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("version", Value::from(f64::from(self.version)));
        out.insert("rules", Value::Array(self.rules.iter().map(ApprovalRule::to_value).collect()));
        Value::Object(out)
    }
}

impl Serialize for ApprovalRulesDocument {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.to_value().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ApprovalRulesDocument {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        Ok(normalize_approval_rules_document(&value))
    }
}

/// `APPROVAL_RULES_FILE`.
pub const APPROVAL_RULES_FILE: &str = "approval-rules.json";
/// `APPROVAL_RULES_MAX`.
pub const APPROVAL_RULES_MAX: usize = 500;
/// `APPROVAL_RULES_MAX_BYTES`.
pub const APPROVAL_RULES_MAX_BYTES: u64 = 512 * 1024;
const MAX_ID_CHARS: usize = 256;
const MAX_TOOL_CHARS: usize = 128;
const MAX_LABEL_CHARS: usize = 200;
/// `BOT_RULE_TEXT_MAX_CHARS` (renderer/shared/bot-rules.ts): counted in characters.
pub const BOT_RULE_TEXT_MAX_CHARS: usize = 120;

fn has_control(value: &str) -> bool {
    value.chars().any(|c| c.is_control() || is_format(c))
}

/// Unicode `Cf` (format characters).
fn is_format(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{0600}'..='\u{0605}'
            | '\u{061C}'
            | '\u{06DD}'
            | '\u{070F}'
            | '\u{0890}'..='\u{0891}'
            | '\u{08E2}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206F}'
            | '\u{FEFF}'
            | '\u{FFF9}'..='\u{FFFB}'
            | '\u{110BD}'
            | '\u{110CD}'
            | '\u{13430}'..='\u{1343F}'
            | '\u{1BCA0}'..='\u{1BCA3}'
            | '\u{1D173}'..='\u{1D17A}'
            | '\u{E0001}'
            | '\u{E0020}'..='\u{E007F}'
    )
}

/// `hasHiddenText`: a control character or a bidirectional override, which could hide what a
/// rule says; emoji joiners and soft hyphens are allowed.
fn has_hidden_text(value: &str) -> bool {
    value.chars().any(|c| {
        c.is_control()
            || matches!(c, '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
    })
}

fn valid_id(value: &Value) -> Option<String> {
    let text = value.as_str()?;
    let len = utf16_len(text);
    (len > 0 && len <= MAX_ID_CHARS && !has_control(text)).then(|| text.to_owned())
}

/// `validToolName`.
fn valid_tool_name(value: &Value) -> Option<String> {
    let text = value.as_str()?;
    let len = utf16_len(text);
    let shape =
        !text.is_empty() && text.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':' | '/' | '-'));
    (len > 0 && len <= MAX_TOOL_CHARS && shape).then(|| text.to_owned())
}

fn has_scheme_prefix(text: &str) -> bool {
    let bytes = text.as_bytes();
    if !bytes.first().is_some_and(u8::is_ascii_lowercase) {
        return false;
    }
    let mut index = 1;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'+' | b'.' | b'-') {
            index += 1;
            continue;
        }
        return text[index..].starts_with("://");
    }
    false
}

/// `normalizeApprovalRuleHost`: a lower-case host without `www.`, a port or a path.
pub fn normalize_approval_rule_host(value: &Value) -> Option<String> {
    let raw = value.as_str()?;
    let mut text = js_trim(raw).to_lowercase();
    if text.is_empty() || utf16_len(&text) > 300 {
        return None;
    }
    if has_scheme_prefix(&text) {
        let parsed = url::Url::parse(&text).ok()?;
        text = parsed.host_str().unwrap_or("").to_owned();
    }
    let head = text.split('/').next().unwrap_or("");
    let head = head.split(':').next().unwrap_or("");
    let head = head.strip_suffix('.').unwrap_or(head);
    let head = head.strip_prefix("www.").unwrap_or(head);
    if head.is_empty()
        || head.len() > 253
        || !head.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-')
    {
        return None;
    }
    if !head.contains('.') || head.starts_with('.') || head.contains("..") {
        return None;
    }
    Some(head.to_owned())
}

/// `normalizeBotRuleText` (renderer/shared/bot-rules.ts).
pub fn normalize_bot_rule_text(text: &str) -> String {
    let collapsed: String = text
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .collect::<String>()
        .split(' ')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let trimmed = collapsed.trim_end_matches(['.', '。']).trim_end();
    trimmed.to_owned()
}

/// `normalizeApprovalRuleText`: the person's words as a natural-language rule stores them.
pub fn normalize_approval_rule_text(value: &Value) -> Option<String> {
    let raw = value.as_str()?;
    let spaced: String = raw.chars().map(|c| if c.is_whitespace() { ' ' } else { c }).collect();
    if has_hidden_text(&spaced) {
        return None;
    }
    let text = normalize_bot_rule_text(raw);
    let length = text.chars().count();
    (length > 0 && length <= BOT_RULE_TEXT_MAX_CHARS).then_some(text)
}

/// `parseApprovalRuleTarget`.
pub fn parse_approval_rule_target(value: &Value) -> Option<ApprovalRuleTarget> {
    let record = value.as_object()?;
    match record.get("kind").and_then(Value::as_str)? {
        "tool" => Some(ApprovalRuleTarget::Tool { tool: valid_tool_name(record.get("tool")?)? }),
        "connector" => Some(ApprovalRuleTarget::Connector { server_id: valid_id(record.get("serverId")?)? }),
        "connector-tool" => Some(ApprovalRuleTarget::ConnectorTool {
            server_id: valid_id(record.get("serverId")?)?,
            tool: valid_tool_name(record.get("tool")?)?,
        }),
        "site" => Some(ApprovalRuleTarget::Site { host: normalize_approval_rule_host(record.get("host")?)? }),
        "text" => Some(ApprovalRuleTarget::Text { text: normalize_approval_rule_text(record.get("text")?)? }),
        _ => None,
    }
}

/// `parseApprovalRuleOwner`.
pub fn parse_approval_rule_owner(value: &Value) -> Option<ApprovalRuleOwner> {
    let record = value.as_object()?;
    match record.get("kind").and_then(Value::as_str)? {
        "mac" => Some(ApprovalRuleOwner::Mac),
        "workspace" => Some(ApprovalRuleOwner::Workspace { workspace_id: valid_id(record.get("workspaceId")?)? }),
        "bot" => Some(ApprovalRuleOwner::Bot { bot_id: valid_id(record.get("botId")?)? }),
        _ => None,
    }
}

/// `DISCLOSURE_TOOL_NAMES`: always asks once, so no Allow rule may skip their card.
pub const DISCLOSURE_TOOL_NAMES: [&str; 4] = ["share_image", "generate_image", "classify", "create_images_studio"];

/// `approvalRuleDecisionsFor`.
pub fn approval_rule_decisions_for(target: &ApprovalRuleTarget) -> &'static [ApprovalRuleDecision] {
    match target {
        ApprovalRuleTarget::Text { .. } => &[ApprovalRuleDecision::Ask, ApprovalRuleDecision::Block],
        ApprovalRuleTarget::Tool { tool } if DISCLOSURE_TOOL_NAMES.contains(&tool.as_str()) => {
            &[ApprovalRuleDecision::Ask, ApprovalRuleDecision::Block]
        }
        _ => &APPROVAL_RULE_DECISIONS,
    }
}

fn is_rule_id(value: &str) -> bool {
    let length = value.chars().count();
    (1..=64).contains(&length) && value.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// `parseApprovalRule`: one stored rule, read strictly.
pub fn parse_approval_rule(value: &Value) -> Option<ApprovalRule> {
    let record = value.as_object()?;
    let id = record.get("id")?.as_str()?;
    if !is_rule_id(id) {
        return None;
    }
    let target = parse_approval_rule_target(record.get("target")?)?;
    let decision = parse_approval_rule_decision(record.get("decision")?)?;
    let owner = parse_approval_rule_owner(record.get("owner")?)?;
    if matches!(target, ApprovalRuleTarget::Text { .. }) && decision == ApprovalRuleDecision::Allow {
        return None;
    }
    let created_at = canonical_iso(record.get("createdAt")?.as_str()?)?;
    let hand_off = record.get("handOff") == Some(&Value::Bool(true))
        && decision == ApprovalRuleDecision::Ask
        && matches!(target, ApprovalRuleTarget::Text { .. });
    let label = record
        .get("label")
        .and_then(Value::as_str)
        .filter(|label| !has_control(label) && !js_trim(label).is_empty())
        // `record.label.trim().slice(0, MAX_LABEL_CHARS)`: trimmed first, cut in UTF-16 units.
        .map(|label| crate::text::slice_utf16(js_trim(label), MAX_LABEL_CHARS));
    Some(ApprovalRule { id: id.to_owned(), target, decision, owner, hand_off, label, created_at })
}

/// `approvalRuleTargetKey`.
pub fn approval_rule_target_key(target: &ApprovalRuleTarget) -> String {
    let parts = match target {
        ApprovalRuleTarget::Tool { tool } => vec!["tool".to_owned(), tool.clone()],
        ApprovalRuleTarget::Connector { server_id } => vec!["connector".to_owned(), server_id.clone()],
        ApprovalRuleTarget::ConnectorTool { server_id, tool } => {
            vec!["connector-tool".to_owned(), server_id.clone(), tool.clone()]
        }
        ApprovalRuleTarget::Site { host } => vec!["site".to_owned(), host.clone()],
        ApprovalRuleTarget::Text { text } => vec!["text".to_owned(), text.to_lowercase()],
    };
    aiden_json::to_string(&Value::Array(parts.into_iter().map(Value::from).collect()))
}

/// `approvalRuleOwnerKey`.
pub fn approval_rule_owner_key(owner: &ApprovalRuleOwner) -> String {
    match owner {
        ApprovalRuleOwner::Mac => "mac".to_owned(),
        ApprovalRuleOwner::Workspace { workspace_id } => format!("workspace:{workspace_id}"),
        ApprovalRuleOwner::Bot { bot_id } => format!("bot:{bot_id}"),
    }
}

/// `emptyApprovalRulesDocument`.
pub fn empty_approval_rules_document() -> ApprovalRulesDocument {
    ApprovalRulesDocument { version: 1, rules: Vec::new() }
}

/// `normalizeApprovalRulesDocument`: a bad or duplicate rule is dropped, never the file.
pub fn normalize_approval_rules_document(value: &Value) -> ApprovalRulesDocument {
    let Some(record) = value.as_object() else { return empty_approval_rules_document() };
    if record.get("version") != Some(&Value::from(1)) {
        return empty_approval_rules_document();
    }
    let Some(candidates) = record.get("rules").and_then(Value::as_array) else {
        return empty_approval_rules_document();
    };
    let mut by_key: HashMap<String, usize> = HashMap::new();
    let mut ids: HashSet<String> = HashSet::new();
    let mut rules: Vec<ApprovalRule> = Vec::new();
    for candidate in candidates {
        let Some(rule) = parse_approval_rule(candidate) else { continue };
        if ids.contains(&rule.id) {
            continue;
        }
        let key = format!("{}\u{0000}{}", approval_rule_owner_key(&rule.owner), approval_rule_target_key(&rule.target));
        if let Some(index) = by_key.get(&key).copied() {
            let earlier = &mut rules[index];
            if rule.decision.strictness() > earlier.decision.strictness() {
                earlier.decision = rule.decision;
                earlier.hand_off = false;
            }
            continue;
        }
        if rules.len() >= APPROVAL_RULES_MAX {
            continue;
        }
        by_key.insert(key, rules.len());
        ids.insert(rule.id.clone());
        rules.push(rule);
    }
    ApprovalRulesDocument { version: 1, rules }
}

/// `isApprovalRulesDocumentSafe`: whether the stored document reads back exactly, rule for rule.
pub fn is_approval_rules_document_safe(value: &Value) -> bool {
    let Some(record) = value.as_object() else { return false };
    if record.get("version") != Some(&Value::from(1)) {
        return false;
    }
    let Some(rules) = record.get("rules").and_then(Value::as_array) else { return false };
    if rules.len() > APPROVAL_RULES_MAX {
        return false;
    }
    if record.keys().any(|key| key != "version" && key != "rules") {
        return false;
    }
    normalize_approval_rules_document(value).rules.len() == rules.len()
}

// ---------------------------------------------------------------------------------------------
// Resolution

/// What an action is, for the target rules. Every field is optional.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ApprovalRuleSubject {
    /// Aiden's own tool name.
    pub tool: Option<String>,
    /// A connected app's tool: `(server_id, tool)`.
    pub connector: Option<(String, String)>,
    /// The site the action is on or goes to.
    pub host: Option<String>,
    /// Acting workspace.
    pub workspace_id: Option<String>,
    /// Root project workspace when acting in a managed worktree: its Block and Ask rules also
    /// answer. Its Allow rules stay with the source workspace.
    pub source_workspace_id: Option<String>,
    /// Acting Bot.
    pub bot_id: Option<String>,
}

/// `ApprovalRuleResolution`.
#[derive(Debug, Clone, PartialEq)]
pub struct ApprovalRuleResolution<'a> {
    /// The deciding decision.
    pub decision: ApprovalRuleDecision,
    /// The deciding rule.
    pub rule: &'a ApprovalRule,
}

/// `approvalRuleOwnerAnswers`: whether a rule's owner answers for this subject. A worktree's source
/// workspace answers with its Block and Ask rules only, never with an Allow.
pub fn approval_rule_owner_answers(
    owner: &ApprovalRuleOwner,
    subject: &ApprovalRuleSubject,
    decision: ApprovalRuleDecision,
) -> bool {
    match owner {
        ApprovalRuleOwner::Mac => true,
        ApprovalRuleOwner::Workspace { workspace_id } => {
            let id = Some(workspace_id.as_str());
            subject.workspace_id.as_deref() == id
                || (decision != ApprovalRuleDecision::Allow && subject.source_workspace_id.as_deref() == id)
        }
        ApprovalRuleOwner::Bot { bot_id } => subject.bot_id.as_deref() == Some(bot_id.as_str()),
    }
}

fn host_matches(rule_host: &str, host: Option<&str>) -> bool {
    let Some(host) = host.filter(|h| !h.is_empty()) else { return false };
    match normalize_approval_rule_host(&Value::from(host)) {
        Some(normalized) => normalized == rule_host || normalized.ends_with(&format!(".{rule_host}")),
        None => false,
    }
}

fn target_matches(target: &ApprovalRuleTarget, subject: &ApprovalRuleSubject) -> bool {
    match target {
        ApprovalRuleTarget::Tool { tool } => subject.tool.as_deref() == Some(tool.as_str()),
        ApprovalRuleTarget::Connector { server_id } => {
            subject.connector.as_ref().is_some_and(|(id, _)| id == server_id)
        }
        ApprovalRuleTarget::ConnectorTool { server_id, tool } => {
            subject.connector.as_ref().is_some_and(|(id, name)| id == server_id && name == tool)
        }
        ApprovalRuleTarget::Site { host } => host_matches(host, subject.host.as_deref()),
        ApprovalRuleTarget::Text { .. } => false,
    }
}

fn rank(rule: &ApprovalRule) -> [u8; 3] {
    [rule.target.specificity(), u8::from(rule.owner != ApprovalRuleOwner::Mac), rule.decision.strictness()]
}

/// `resolveApprovalRule`: Block wins, else the most specific rule; at equal specificity a workspace's
/// or Bot's own rule beats one for the whole Mac, then the stricter one. A worktree's own Allow never
/// overrides its source workspace's Ask.
pub fn resolve_approval_rule<'a>(
    rules: &'a [ApprovalRule],
    subject: &ApprovalRuleSubject,
) -> Option<ApprovalRuleResolution<'a>> {
    let mut best: Option<&ApprovalRule> = None;
    let mut block: Option<&ApprovalRule> = None;
    let mut source_ask: Option<&ApprovalRule> = None;
    let source = subject.source_workspace_id.as_deref().filter(|id| subject.workspace_id.as_deref() != Some(*id));
    let owned_by = |rule: &ApprovalRule, id: Option<&str>| match &rule.owner {
        ApprovalRuleOwner::Workspace { workspace_id } => id == Some(workspace_id.as_str()),
        _ => false,
    };
    for rule in rules {
        if matches!(rule.target, ApprovalRuleTarget::Text { .. })
            || !approval_rule_owner_answers(&rule.owner, subject, rule.decision)
            || !target_matches(&rule.target, subject)
        {
            continue;
        }
        if rule.decision == ApprovalRuleDecision::Block && block.is_none_or(|b| rank(rule) > rank(b)) {
            block = Some(rule);
        }
        if rule.decision == ApprovalRuleDecision::Ask
            && owned_by(rule, source)
            && source_ask.is_none_or(|b| rank(rule) > rank(b))
        {
            source_ask = Some(rule);
        }
        if best.is_none_or(|b| rank(rule) > rank(b)) {
            best = Some(rule);
        }
    }
    if let Some(rule) = block {
        return Some(ApprovalRuleResolution { decision: ApprovalRuleDecision::Block, rule });
    }
    if let (Some(rule), Some(own)) = (source_ask, best)
        && own.decision == ApprovalRuleDecision::Allow
        && owned_by(own, subject.workspace_id.as_deref())
    {
        return Some(ApprovalRuleResolution { decision: ApprovalRuleDecision::Ask, rule });
    }
    best.map(|rule| ApprovalRuleResolution { decision: rule.decision, rule })
}

/// `approvalRuleHostOf`: the site a call names in its `url` argument.
pub fn approval_rule_host_of(args: &Value) -> Option<String> {
    let url = args.as_object()?.get("url")?.as_str()?;
    if utf16_len(url) > 4096 {
        return None;
    }
    let parsed = url::Url::parse(url).ok()?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return None;
    }
    normalize_approval_rule_host(&Value::from(parsed.host_str().unwrap_or("")))
}

/// `approvalTextRulesFor`: the natural-language rules that answer for this Bot.
pub fn approval_text_rules_for<'a>(rules: &'a [ApprovalRule], bot_id: &str) -> Vec<&'a ApprovalRule> {
    rules
        .iter()
        .filter(|rule| matches!(rule.target, ApprovalRuleTarget::Text { .. }))
        .filter(|rule| {
            approval_rule_owner_answers(
                &rule.owner,
                &ApprovalRuleSubject { bot_id: Some(bot_id.to_owned()), ..Default::default() },
                rule.decision,
            )
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// The page

/// Where a row on the page comes from, so Change and Remove reach the right store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalRuleRowRef {
    /// A rule on this page.
    Rule {
        /// Rule id.
        id: String,
    },
    /// A workspace's remembered exact command or file.
    WorkspaceExact {
        /// Rule id.
        id: String,
    },
    /// A Bot's allow-list entry.
    BotAllow {
        /// Bot id.
        bot_id: String,
        /// Entry id.
        entry_id: String,
    },
    /// A folder a Bot may change.
    BotFolder {
        /// Bot id.
        bot_id: String,
        /// Entry id.
        entry_id: String,
    },
    /// A Bot rule from before this page.
    BotRule {
        /// Bot id.
        bot_id: String,
        /// Rule id.
        rule_id: String,
    },
    /// "Allowed in this workspace" on a Mac card.
    WorkspaceMac {
        /// Workspace id.
        workspace_id: String,
        /// Which part of the Mac.
        grant: crate::approval_mode::MacGrantClass,
    },
    /// "Allowed in this chat" on a Bot's Mac card.
    BotChatMac {
        /// Bot id.
        bot_id: String,
        /// Grant id.
        grant_id: String,
    },
    /// The legacy Computer Use switch "Always allow in every chat".
    ComputerUseEverywhere,
}

impl ApprovalRuleRowRef {
    /// The reference as the JSON the renderer sends.
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("source", Value::from(self.source()));
        match self {
            Self::Rule { id } | Self::WorkspaceExact { id } => {
                out.insert("id", Value::from(id.as_str()));
            }
            Self::BotAllow { bot_id, entry_id } | Self::BotFolder { bot_id, entry_id } => {
                out.insert("botId", Value::from(bot_id.as_str()));
                out.insert("entryId", Value::from(entry_id.as_str()));
            }
            Self::BotRule { bot_id, rule_id } => {
                out.insert("botId", Value::from(bot_id.as_str()));
                out.insert("ruleId", Value::from(rule_id.as_str()));
            }
            Self::WorkspaceMac { workspace_id, grant } => {
                out.insert("workspaceId", Value::from(workspace_id.as_str()));
                out.insert("grant", Value::from(grant.as_str()));
            }
            Self::BotChatMac { bot_id, grant_id } => {
                out.insert("botId", Value::from(bot_id.as_str()));
                out.insert("grantId", Value::from(grant_id.as_str()));
            }
            Self::ComputerUseEverywhere => {}
        }
        Value::Object(out)
    }

    /// The `source` the renderer sends.
    pub fn source(&self) -> &'static str {
        match self {
            Self::Rule { .. } => "rule",
            Self::WorkspaceExact { .. } => "workspace-exact",
            Self::BotAllow { .. } => "bot-allow",
            Self::BotFolder { .. } => "bot-folder",
            Self::BotRule { .. } => "bot-rule",
            Self::WorkspaceMac { .. } => "workspace-mac",
            Self::BotChatMac { .. } => "bot-chat-mac",
            Self::ComputerUseEverywhere => "computer-use-everywhere",
        }
    }
}

const MAC_GRANTS: [&str; 3] = ["shell", "files", "computer-use"];

/// `parseApprovalRuleRowRef`: strict parse of a row reference from the renderer.
pub fn parse_approval_rule_row_ref(value: &Value) -> Result<ApprovalRuleRowRef, String> {
    let record = value.as_object().ok_or_else(invalid_rule)?;
    let source = record.get("source").and_then(Value::as_str).unwrap_or_default();
    match source {
        "rule" | "workspace-exact" => {
            if has_exact_keys(record, [], ["source", "id"])
                && let Some(id) = record.get("id").and_then(Value::as_str).filter(|id| is_rule_id(id))
            {
                return Ok(if source == "rule" {
                    ApprovalRuleRowRef::Rule { id: id.to_owned() }
                } else {
                    ApprovalRuleRowRef::WorkspaceExact { id: id.to_owned() }
                });
            }
        }
        "bot-allow" | "bot-folder" => {
            if has_exact_keys(record, [], ["source", "botId", "entryId"])
                && let (Some(bot_id), Some(entry_id)) =
                    (record.get("botId").and_then(valid_id), record.get("entryId").and_then(valid_id))
            {
                return Ok(if source == "bot-allow" {
                    ApprovalRuleRowRef::BotAllow { bot_id, entry_id }
                } else {
                    ApprovalRuleRowRef::BotFolder { bot_id, entry_id }
                });
            }
        }
        "bot-rule" => {
            if has_exact_keys(record, [], ["source", "botId", "ruleId"])
                && let (Some(bot_id), Some(rule_id)) =
                    (record.get("botId").and_then(valid_id), record.get("ruleId").and_then(valid_id))
            {
                return Ok(ApprovalRuleRowRef::BotRule { bot_id, rule_id });
            }
        }
        "workspace-mac" => {
            if has_exact_keys(record, [], ["source", "workspaceId", "grant"])
                && let (Some(workspace_id), Some(grant)) = (
                    record.get("workspaceId").and_then(valid_id),
                    record.get("grant").and_then(Value::as_str).filter(|grant| MAC_GRANTS.contains(grant)),
                )
                && let Some(grant) = crate::approval_mode::MacGrantClass::parse(grant)
            {
                return Ok(ApprovalRuleRowRef::WorkspaceMac { workspace_id, grant });
            }
        }
        "bot-chat-mac" => {
            if has_exact_keys(record, [], ["source", "botId", "grantId"])
                && let (Some(bot_id), Some(grant_id)) = (
                    record.get("botId").and_then(valid_id),
                    record.get("grantId").and_then(Value::as_str).filter(|id| is_rule_id(id)),
                )
            {
                return Ok(ApprovalRuleRowRef::BotChatMac { bot_id, grant_id: grant_id.to_owned() });
            }
        }
        "computer-use-everywhere" if has_exact_keys(record, [], ["source"]) => {
            return Ok(ApprovalRuleRowRef::ComputerUseEverywhere);
        }
        _ => {}
    }
    Err(invalid_rule())
}

fn invalid_rule() -> String {
    "Invalid rule.".to_owned()
}

/// `ApprovalRuleAddInput`.
#[derive(Debug, Clone, PartialEq)]
pub struct ApprovalRuleAddInput {
    /// Target.
    pub target: ApprovalRuleTarget,
    /// Decision.
    pub decision: ApprovalRuleDecision,
    /// Owner; absent is the whole Mac.
    pub owner: Option<ApprovalRuleOwner>,
    /// "Do it myself".
    pub hand_off: bool,
    /// Picker label.
    pub label: Option<String>,
}

/// `parseApprovalRuleAddInput`.
pub fn parse_approval_rule_add_input(value: &Value) -> Result<ApprovalRuleAddInput, String> {
    let record = value.as_object().ok_or_else(invalid_rule)?;
    if !has_exact_keys(record, [], ["target", "decision", "owner", "handOff", "label"]) {
        return Err(invalid_rule());
    }
    let target = parse_approval_rule_target(record.get("target").unwrap_or(&Value::Null));
    let Some(target) = target else {
        let is_text = record.get("target").and_then(|t| t.get("kind")).and_then(Value::as_str) == Some("text");
        return Err(if is_text {
            format!("Describe the action in a few words, in up to {BOT_RULE_TEXT_MAX_CHARS} characters.")
        } else {
            invalid_rule()
        });
    };
    let decision = record.get("decision").and_then(parse_approval_rule_decision);
    let Some(decision) = decision.filter(|decision| approval_rule_decisions_for(&target).contains(decision)) else {
        return Err(invalid_rule());
    };
    let owner = match record.get("owner") {
        None => None,
        Some(value) => {
            let owner = parse_approval_rule_owner(value).ok_or_else(invalid_rule)?;
            if matches!(owner, ApprovalRuleOwner::Bot { .. }) {
                return Err(invalid_rule());
            }
            Some(owner)
        }
    };
    if record.get("handOff").is_some_and(|value| value != &Value::Bool(true) && value != &Value::Bool(false)) {
        return Err(invalid_rule());
    }
    if let Some(label) = record.get("label") {
        let valid = label.as_str().is_some_and(|label| utf16_len(label) <= MAX_LABEL_CHARS && !has_control(label));
        if !valid {
            return Err(invalid_rule());
        }
    }
    let label =
        record.get("label").and_then(Value::as_str).map(js_trim).filter(|label| !label.is_empty()).map(str::to_owned);
    Ok(ApprovalRuleAddInput {
        target,
        decision,
        owner,
        hand_off: record.get("handOff") == Some(&Value::Bool(true)),
        label,
    })
}

/// `ApprovalRuleChangeInput`.
#[derive(Debug, Clone, PartialEq)]
pub struct ApprovalRuleChangeInput {
    /// Which row.
    pub row_ref: ApprovalRuleRowRef,
    /// New decision.
    pub decision: Option<ApprovalRuleDecision>,
    /// New "Do it myself".
    pub hand_off: Option<bool>,
}

/// `parseApprovalRuleChangeInput`.
pub fn parse_approval_rule_change_input(value: &Value) -> Result<ApprovalRuleChangeInput, String> {
    let record = value.as_object().ok_or_else(invalid_rule)?;
    if !has_exact_keys(record, [], ["ref", "decision", "handOff"]) {
        return Err(invalid_rule());
    }
    let row_ref = parse_approval_rule_row_ref(record.get("ref").ok_or_else(invalid_rule)?)?;
    let decision =
        record.get("decision").map(|value| parse_approval_rule_decision(value).ok_or_else(invalid_rule)).transpose()?;
    if record.get("handOff").is_some_and(|value| value != &Value::Bool(true) && value != &Value::Bool(false)) {
        return Err(invalid_rule());
    }
    if decision.is_none() && record.get("handOff").is_none() {
        return Err(invalid_rule());
    }
    Ok(ApprovalRuleChangeInput { row_ref, decision, hand_off: record.get("handOff").and_then(Value::as_bool) })
}

/// `describeApprovalRuleTarget`: the row's title.
pub fn describe_approval_rule_target(target: &ApprovalRuleTarget, label: Option<&str>) -> String {
    if let Some(label) = label.filter(|label| !label.is_empty()) {
        return label.to_owned();
    }
    match target {
        ApprovalRuleTarget::Tool { tool } => tool.clone(),
        ApprovalRuleTarget::Connector { server_id } => server_id.clone(),
        ApprovalRuleTarget::ConnectorTool { server_id, tool } => format!("{server_id} · {tool}"),
        ApprovalRuleTarget::Site { host } => host.clone(),
        ApprovalRuleTarget::Text { text } => {
            let mut chars = text.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase().collect::<String>(), chars.as_str()),
                None => String::new(),
            }
        }
    }
}

/// `approvalRuleKindLabel`.
pub fn approval_rule_kind_label(kind: &str) -> &'static str {
    match kind {
        "tool" | "connector-tool" => "Tool",
        "connector" => "Connected app",
        "site" => "Site",
        "text" => "When a Bot wants to",
        _ => "Tool",
    }
}
