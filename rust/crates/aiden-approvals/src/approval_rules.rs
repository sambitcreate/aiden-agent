//! Ports renderer/shared/approval-rules.ts
//!
//! The rules page's resolution: which Settings → Approvals rule decides an
//! action. Block wins, else the most specific rule (site > tool > connector);
//! at equal specificity a rule owned by the workspace or Bot beats one for
//! the whole Mac, then the stricter one. The page's store, IPC parsing and
//! rows are later milestones; only what the gate's callers read lives here.

use aiden_json::Value;

use crate::text::{js_trim, utf16_len};

/// `ApprovalRuleDecision`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
#[derive(Debug, Clone, PartialEq, Eq)]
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
    fn specificity(&self) -> u8 {
        match self {
            Self::Site { .. } => 3,
            Self::Tool { .. } | Self::ConnectorTool { .. } => 2,
            Self::Connector { .. } => 1,
            Self::Text { .. } => 0,
        }
    }
}

/// Whom a rule answers for.
#[derive(Debug, Clone, PartialEq, Eq)]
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

/// `ApprovalRule` (the fields resolution reads).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalRule {
    /// Id.
    pub id: String,
    /// Target.
    pub target: ApprovalRuleTarget,
    /// Decision.
    pub decision: ApprovalRuleDecision,
    /// Owner.
    pub owner: ApprovalRuleOwner,
    /// ISO creation time.
    pub created_at: String,
}

/// What an action is, for the target rules.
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
    /// Acting Bot.
    pub bot_id: Option<String>,
}

/// `ApprovalRuleResolution`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalRuleResolution<'a> {
    /// The deciding decision.
    pub decision: ApprovalRuleDecision,
    /// The deciding rule.
    pub rule: &'a ApprovalRule,
}

/// `approvalRuleOwnerAnswers`.
pub fn approval_rule_owner_answers(owner: &ApprovalRuleOwner, subject: &ApprovalRuleSubject) -> bool {
    match owner {
        ApprovalRuleOwner::Mac => true,
        ApprovalRuleOwner::Workspace { workspace_id } => subject.workspace_id.as_deref() == Some(workspace_id.as_str()),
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

/// `resolveApprovalRule`.
pub fn resolve_approval_rule<'a>(
    rules: &'a [ApprovalRule],
    subject: &ApprovalRuleSubject,
) -> Option<ApprovalRuleResolution<'a>> {
    let mut best: Option<&ApprovalRule> = None;
    let mut block: Option<&ApprovalRule> = None;
    for rule in rules {
        if matches!(rule.target, ApprovalRuleTarget::Text { .. })
            || !approval_rule_owner_answers(&rule.owner, subject)
            || !target_matches(&rule.target, subject)
        {
            continue;
        }
        if rule.decision == ApprovalRuleDecision::Block && block.is_none_or(|b| rank(rule) > rank(b)) {
            block = Some(rule);
        }
        if best.is_none_or(|b| rank(rule) > rank(b)) {
            best = Some(rule);
        }
    }
    if let Some(rule) = block {
        return Some(ApprovalRuleResolution { decision: ApprovalRuleDecision::Block, rule });
    }
    best.map(|rule| ApprovalRuleResolution { decision: rule.decision, rule })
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
