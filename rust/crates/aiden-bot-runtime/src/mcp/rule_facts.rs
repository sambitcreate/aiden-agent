//! What a Bot's rules read about one connector tool call.

use std::collections::BTreeMap;

use aiden_approvals::approval_rules::{ApprovalRule, ApprovalRuleDecision, ApprovalRuleTarget};
use aiden_bots::mcp_inventory::BotMcpRemoteTool;
use aiden_bots::rules::mcp_support::{
    BotRuntimeConnection as RulesConnection, BotRuntimeMcpToolAuthority as RulesMcpGrant,
    BotToolFacts as RulesBotToolFacts, McpToolGrantEffect, SubagentMcpRemoteTool as RulesRemoteTool,
};
use aiden_bots::rules::types::{BotRule, BotRuleBehavior};
use aiden_bots::runtime_authority::{BotRuntimeConnectionAuthority, BotRuntimeMcpToolAuthority};

/// The rules classifier's facts adapter over the policy facts.
pub(crate) struct McpRuleFacts {
    connections: Vec<RulesConnection>,
    grants: BTreeMap<String, RulesMcpGrant>,
    descriptor: Option<RulesRemoteTool>,
}

impl McpRuleFacts {
    /// `serving` is the connection that runs the tool: two accounts of one app have the same grants.
    pub(crate) fn new(
        serving: Option<&BotRuntimeConnectionAuthority>,
        tools: &BTreeMap<String, BotRuntimeMcpToolAuthority>,
        descriptor: Option<&BotMcpRemoteTool>,
    ) -> Self {
        let connections = serving
            .into_iter()
            .map(|connection| RulesConnection {
                source_id: connection.source_id.clone(),
                tools: connection.tools.iter().map(rules_mcp_grant).collect(),
            })
            .collect();
        let grants = tools.iter().map(|(name, grant)| (name.clone(), rules_mcp_grant(grant))).collect();
        Self { connections, grants, descriptor: descriptor.map(rules_remote_tool) }
    }
}

impl RulesBotToolFacts for McpRuleFacts {
    fn connections(&self) -> &[RulesConnection] {
        &self.connections
    }

    fn mcp_tools(&self) -> &BTreeMap<String, RulesMcpGrant> {
        &self.grants
    }

    fn mcp_tool_descriptor(&self, _name: &str) -> Option<RulesRemoteTool> {
        self.descriptor.clone()
    }
}

fn rules_mcp_grant(grant: &BotRuntimeMcpToolAuthority) -> RulesMcpGrant {
    RulesMcpGrant {
        tool_id: grant.tool_id.clone(),
        name: grant.name.clone(),
        effect: if grant.effect == "mutating" { McpToolGrantEffect::Mutating } else { McpToolGrantEffect::Read },
        input_schema_fingerprint: grant.input_schema_fingerprint.clone(),
        output_schema_fingerprint: grant.output_schema_fingerprint.clone(),
        effect_fingerprint: grant.effect_fingerprint.clone(),
        exact_fingerprint: grant.exact_fingerprint.clone(),
    }
}

fn rules_remote_tool(tool: &BotMcpRemoteTool) -> RulesRemoteTool {
    RulesRemoteTool {
        name: tool.name.clone(),
        description: tool.description.clone(),
        input_schema: tool.input_schema.as_ref().map(crate::tools::to_serde),
        output_schema: tool.output_schema.as_ref().map(crate::tools::to_serde),
        annotations: tool.annotations.as_ref().map(crate::tools::to_serde),
        execution: tool.execution.as_ref().map(crate::tools::to_serde),
    }
}

/// A rules-page rule in words as the Bot rule the classifier reads (`pageTextBotRule`).
pub fn page_text_bot_rule(rule: &ApprovalRule) -> BotRule {
    BotRule {
        id: format!("custom.{}", rule.id),
        action_class: None,
        text: Some(match &rule.target {
            ApprovalRuleTarget::Text { text } => text.clone(),
            _ => String::new(),
        }),
        behavior: if rule.decision == ApprovalRuleDecision::Ask && rule.hand_off {
            BotRuleBehavior::HandOff
        } else {
            BotRuleBehavior::Ask
        },
        locked: false,
    }
}
