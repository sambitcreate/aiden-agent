//! `renderer/shared/tool-approval-scope.ts`: approval scopes shared by the approval gate, the
//! approval card and the Aiden Remote wire contract.
//!
//! `once` authorizes the exact call; `chat` the same normalized target for the rest of the chat;
//! `always` persists that rule for the workspace; `workspace` (desktop only) allows that part of
//! the computer in the workspace. Remote projections strip `workspace`.

use aiden_json::{Value, to_string};

/// `ToolApprovalScope`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToolApprovalScope {
    /// `"once"`.
    Once,
    /// `"chat"`.
    Chat,
    /// `"always"`.
    Always,
    /// `"workspace"`.
    Workspace,
}

/// `TOOL_APPROVAL_SCOPES`, in order.
pub const TOOL_APPROVAL_SCOPES: [ToolApprovalScope; 4] =
    [ToolApprovalScope::Once, ToolApprovalScope::Chat, ToolApprovalScope::Always, ToolApprovalScope::Workspace];

impl ToolApprovalScope {
    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Once => "once",
            Self::Chat => "chat",
            Self::Always => "always",
            Self::Workspace => "workspace",
        }
    }

    /// `toolApprovalScopeLabel`.
    pub fn label(self) -> &'static str {
        match self {
            Self::Once => "Allow once",
            Self::Chat => "Allow in this chat",
            Self::Always | Self::Workspace => "Allow in this workspace",
        }
    }
}

/// `parseToolApprovalScope`.
pub fn parse_tool_approval_scope(value: &Value) -> Option<ToolApprovalScope> {
    match value.as_str()? {
        "once" => Some(ToolApprovalScope::Once),
        "chat" => Some(ToolApprovalScope::Chat),
        "always" => Some(ToolApprovalScope::Always),
        "workspace" => Some(ToolApprovalScope::Workspace),
        _ => None,
    }
}

/// `parseRemoteToolApprovalScope`: any scope but the desktop-only `workspace`.
pub fn parse_remote_tool_approval_scope(value: &Value) -> Option<ToolApprovalScope> {
    parse_tool_approval_scope(value).filter(|scope| *scope != ToolApprovalScope::Workspace)
}

/// `remoteOfferedScopes`: the list without `workspace`, or `None` (omit the field) when only a
/// one-time allow is left. Both native clients reject an empty list and accept a missing one.
pub fn remote_offered_scopes(value: &Value) -> Option<Vec<Value>> {
    let items = value.as_array()?;
    let offered: Vec<Value> = items.iter().filter(|scope| scope.as_str() != Some("workspace")).cloned().collect();
    offered.iter().any(|scope| scope.as_str() != Some("once")).then_some(offered)
}

/// `ScopedApprovalToolName`: tools whose calls an approval rule can remember.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopedApprovalToolName {
    /// `"run_command"`.
    RunCommand,
    /// `"write_file"`.
    WriteFile,
    /// `"edit_file"`.
    EditFile,
}

/// `isScopedApprovalToolName`, returning the parsed name.
pub fn scoped_approval_tool_name(value: &str) -> Option<ScopedApprovalToolName> {
    match value {
        "run_command" => Some(ScopedApprovalToolName::RunCommand),
        "write_file" => Some(ScopedApprovalToolName::WriteFile),
        "edit_file" => Some(ScopedApprovalToolName::EditFile),
        _ => None,
    }
}

/// `describeToolApprovalRule`.
pub fn describe_tool_approval_rule(tool_name: ScopedApprovalToolName, pattern: &str) -> String {
    match tool_name {
        ScopedApprovalToolName::RunCommand => format!("Run exactly: {pattern}"),
        ScopedApprovalToolName::WriteFile => format!("Create or replace {pattern}"),
        ScopedApprovalToolName::EditFile => format!("Edit {pattern}"),
    }
}

/// `rememberableApprovalScopes`: the broader-than-once scopes a card may offer, in canonical
/// order; unknown names are ignored and nothing is offered unless the approval can be allowed.
pub fn rememberable_approval_scopes(scopes: Option<&[Value]>, can_allow: bool) -> Vec<ToolApprovalScope> {
    let Some(scopes) = scopes.filter(|_| can_allow) else { return Vec::new() };
    let offered: Vec<ToolApprovalScope> = scopes.iter().filter_map(parse_tool_approval_scope).collect();
    [ToolApprovalScope::Chat, ToolApprovalScope::Always, ToolApprovalScope::Workspace]
        .into_iter()
        .filter(|scope| offered.contains(scope))
        .collect()
}

/// `BotApprovalSiteAction`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotApprovalSiteAction {
    /// `"click"`.
    Click,
    /// `"type"`.
    Type,
    /// `"press"`.
    Press,
}

impl BotApprovalSiteAction {
    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Click => "click",
            Self::Type => "type",
            Self::Press => "press",
        }
    }
}

/// `BotApprovalRuleTarget`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotApprovalRuleTarget {
    /// `{ kind: "connection", serverId, tool }`.
    Connection {
        /// MCP server id.
        server_id: String,
        /// Tool name.
        tool: String,
    },
    /// `{ kind: "site", host, action }`.
    Site {
        /// Site host.
        host: String,
        /// Allowed action.
        action: BotApprovalSiteAction,
    },
}

/// `BOT_APPROVAL_RULES_PER_BOT_MAX`.
pub const BOT_APPROVAL_RULES_PER_BOT_MAX: usize = 50;

/// `BOT_APPROVAL_REPEAT_COUNT`: approvals of one class in 14 days, with no denial, that count
/// as a repeat.
pub const BOT_APPROVAL_REPEAT_COUNT: u32 = 3;

/// `botApprovalRuleKey`: `JSON.stringify` of the target's identifying tuple.
pub fn bot_approval_rule_key(target: &BotApprovalRuleTarget) -> String {
    let parts = match target {
        BotApprovalRuleTarget::Connection { server_id, tool } => ["connection", server_id.as_str(), tool.as_str()],
        BotApprovalRuleTarget::Site { host, action } => ["site", host.as_str(), action.as_str()],
    };
    to_string(&Value::Array(parts.into_iter().map(Value::from).collect()))
}

/// `describeBotApprovalRule`.
pub fn describe_bot_approval_rule(target: &BotApprovalRuleTarget, label: &str) -> String {
    match target {
        BotApprovalRuleTarget::Connection { .. } => label.to_owned(),
        BotApprovalRuleTarget::Site { host, action } => {
            let verb = match action {
                BotApprovalSiteAction::Click => "Click",
                BotApprovalSiteAction::Type => "Type",
                BotApprovalSiteAction::Press => "Press keys",
            };
            format!("{verb} on {host}")
        }
    }
}

/// `botAlwaysAllowLabel`.
pub fn bot_always_allow_label(bot_name: &str) -> String {
    format!("Always allow for {bot_name}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiden_json::parse;

    fn values(json: &str) -> Vec<Value> {
        parse(json).ok().and_then(|v| v.as_array().cloned()).unwrap_or_default()
    }

    #[test]
    fn remote_projection_strips_workspace_and_omits_once_only_lists() {
        assert_eq!(parse_remote_tool_approval_scope(&Value::from("workspace")), None);
        assert_eq!(parse_remote_tool_approval_scope(&Value::from("chat")), Some(ToolApprovalScope::Chat));
        assert_eq!(parse_tool_approval_scope(&Value::from("ONCE")), None);
        let offered = parse(r#"["once","workspace"]"#).ok();
        assert_eq!(offered.as_ref().and_then(remote_offered_scopes), None);
        let offered = parse(r#"["once","workspace","always"]"#).ok();
        assert_eq!(offered.as_ref().and_then(remote_offered_scopes), Some(values(r#"["once","always"]"#)));
        assert_eq!(remote_offered_scopes(&Value::from("once")), None);
    }

    #[test]
    fn rememberable_scopes_are_canonical_and_need_an_allow() {
        let scopes = values(r#"["workspace","bogus","once","chat"]"#);
        assert_eq!(
            rememberable_approval_scopes(Some(&scopes), true),
            [ToolApprovalScope::Chat, ToolApprovalScope::Workspace]
        );
        assert!(rememberable_approval_scopes(Some(&scopes), false).is_empty());
        assert!(rememberable_approval_scopes(None, true).is_empty());
    }

    #[test]
    fn bot_rule_keys_and_descriptions_match_typescript() {
        let site = BotApprovalRuleTarget::Site { host: "example.com".into(), action: BotApprovalSiteAction::Press };
        assert_eq!(bot_approval_rule_key(&site), r#"["site","example.com","press"]"#);
        assert_eq!(describe_bot_approval_rule(&site, "ignored"), "Press keys on example.com");
        let connection = BotApprovalRuleTarget::Connection { server_id: "s\"1".into(), tool: "t".into() };
        assert_eq!(bot_approval_rule_key(&connection), r#"["connection","s\"1","t"]"#);
        assert_eq!(describe_bot_approval_rule(&connection, "Linear: create"), "Linear: create");
        assert_eq!(describe_tool_approval_rule(ScopedApprovalToolName::RunCommand, "ls"), "Run exactly: ls");
        assert_eq!(ToolApprovalScope::Always.label(), ToolApprovalScope::Workspace.label());
    }
}
