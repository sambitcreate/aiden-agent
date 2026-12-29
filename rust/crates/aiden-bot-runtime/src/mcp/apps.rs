//! MCP Apps in a Bot's conversation (`main/services/mcp-apps-bot.ts`): what the Bot's own authority
//! says about an app's server and tools.
//!
//! An app may reach only a server the Bot is allowed to use, and call only a tool that server's
//! grant lists, with exactly the schemas and effect the Bot was granted. A call the Bot's rules would
//! hand off to the person, or a Block in the rules page's words, is refused; the rest goes to the
//! gate as a Bot-bound call (docs/mcp/mcp-apps.md).

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use aiden_approvals::approval_rules::{
    ApprovalRule, ApprovalRuleDecision, ApprovalRuleSubject, approval_rule_host_of, approval_text_rules_for,
    resolve_approval_rule,
};
use aiden_approvals::gate::{GateAccess, PageRule};
use aiden_bots::mcp_inventory::BotMcpRemoteTool;
use aiden_bots::rules::classify::classify_bot_action;
use aiden_bots::rules::decide::decide_bot_rule;
use aiden_bots::rules::mcp_action::describe_mcp_action;
use aiden_bots::rules::types::{BotBaseline, BotRule, BotRuled, bot_rule_label};
use aiden_bots::runtime_authority::{BotRuntimeEffectiveAuthority, BotRuntimeMcpToolAuthority};
use aiden_bots::tool_authority::bot_mcp_live_tool_matches_grant;
use aiden_chat_orchestration::mcp_apps::{
    McpAppBotFacts, McpAppBotRuled, McpAppHookVerdict, McpAppToolCall, McpAppToolFacts,
};
use aiden_mcp::identity::mcp_remote_tool_descriptor;
use aiden_shared::mcp_apps::mcp_app_bot_id_of;
use serde_json::Value;

use super::rule_facts::{McpRuleFacts, page_text_bot_rule};
use crate::bot_tool_assembly::BotAdmission;
use crate::tools::to_serde;

const SERVER_REFUSED: &str = "This Bot isn't allowed to use this app's server.";
const TOOL_REFUSED: &str = "This Bot isn't allowed to use that tool.";
const TOOL_CHANGED: &str = "That tool changed since this Bot was given it. Review the Bot's access first.";

/// Whether a chat or Bot whose apps are kept still exists (`mcpAppOwnerExists`), for the sweep.
pub fn mcp_app_owner_exists(chat_id: &str, chat: impl Fn(&str) -> bool, bot: impl Fn(&str) -> bool) -> bool {
    match mcp_app_bot_id_of(chat_id) {
        Some(bot_id) => bot(bot_id),
        None => chat(chat_id),
    }
}

/// The Bot's PreToolUse hooks, asked about one app tool call.
pub struct McpAppHookCall<'a> {
    /// The Bot.
    pub bot_id: &'a str,
    /// The folder its hooks run in.
    pub folder: &'a str,
    /// The tool's model-facing name.
    pub tool_name: &'a str,
    /// The tool call's arguments.
    pub args: &'a Value,
}

/// What the Bot's app policy reads (`McpAppBotPolicyDeps`); the desktop passes the real stores,
/// hooks and admission.
#[async_trait::async_trait]
pub trait McpAppBotPorts: Send + Sync {
    /// The Bot's authority as admitted now. Released when the policy has answered.
    async fn admit(&self, bot_id: &str) -> Result<Arc<dyn BotAdmission>, String>;
    /// The Bot's PreToolUse hooks' answer, run in its folder with its scopes.
    async fn pre_tool_use(&self, call: McpAppHookCall<'_>) -> McpAppHookVerdict;
    /// Every rule on the rules page; an error when unreadable.
    fn approval_rules(&self) -> Result<Vec<ApprovalRule>, String>;
    /// The Bot's own effective rules.
    fn bot_rules(&self, bot_id: &str) -> Result<Vec<BotRule>, String>;
}

struct Admitted(Arc<dyn BotAdmission>);

impl Drop for Admitted {
    fn drop(&mut self) {
        self.0.release();
    }
}

fn allows_server(authority: &BotRuntimeEffectiveAuthority, server_id: &str) -> bool {
    authority.connections.iter().any(|connection| connection.source_id == server_id)
}

/// The Bot's grant for one of the server's tools (`mcpAppBotToolGrant`), or why it may not call it:
/// it has none, or the tool's schemas or effect are no longer the ones it was granted.
fn tool_grant<'a>(
    authority: &'a BotRuntimeEffectiveAuthority,
    server_id: &str,
    live: &BotMcpRemoteTool,
) -> Result<&'a BotRuntimeMcpToolAuthority, String> {
    let connection = authority.connections.iter().find(|connection| connection.source_id == server_id);
    let connection = connection.ok_or_else(|| SERVER_REFUSED.to_owned())?;
    let grant = connection.tools.iter().find(|grant| grant.name == live.name);
    let grant = grant.ok_or_else(|| TOOL_REFUSED.to_owned())?;
    if bot_mcp_live_tool_matches_grant(grant, Some(live)) { Ok(grant) } else { Err(TOOL_CHANGED.to_owned()) }
}

/// The Bot's policy for its conversation's apps (`createMcpAppBotPolicy`), read fresh under the
/// Bot's admitted authority for every request.
#[derive(Clone)]
pub struct McpAppBotPolicy {
    ports: Arc<dyn McpAppBotPorts>,
}

impl McpAppBotPolicy {
    /// A policy over the app's stores, hooks and admission.
    pub fn new(ports: Arc<dyn McpAppBotPorts>) -> Self {
        Self { ports }
    }

    async fn admitted(&self, bot_id: &str) -> Result<Admitted, String> {
        self.ports.admit(bot_id).await.map(Admitted)
    }

    /// Servers among `server_ids` the Bot may use now.
    pub async fn allowed_servers(&self, bot_id: &str, server_ids: Vec<String>) -> Result<HashSet<String>, String> {
        let admission = self.admitted(bot_id).await?;
        let authority = admission.0.authority();
        Ok(server_ids.into_iter().filter(|id| allows_server(authority, id)).collect())
    }

    /// Refuses unless the Bot may still use the server.
    pub async fn admit(&self, bot_id: &str, server_id: &str) -> Result<(), String> {
        let admission = self.admitted(bot_id).await?;
        if allows_server(admission.0.authority(), server_id) { Ok(()) } else { Err(SERVER_REFUSED.to_owned()) }
    }

    /// The facts the Bot's own call of the same tool would meet: its grant, its PreToolUse hooks,
    /// Settings → Approvals for this Bot, and its rules. The call is Bot-bound, so no workspace mode
    /// applies, and a hook's allow changes nothing.
    pub async fn tool_facts(&self, bot_id: &str, call: &McpAppToolCall) -> Result<McpAppToolFacts, String> {
        let admission = self.admitted(bot_id).await?;
        let authority = admission.0.authority();
        let live = BotMcpRemoteTool::from(mcp_remote_tool_descriptor(&call.tool));
        // Read once per call so the page's rules and its words agree; an unreadable rule book asks.
        let page_rules = self.ports.approval_rules().ok();
        let grant = tool_grant(authority, &call.server_id, &live)?;
        let args = to_serde(&call.args);
        let hook = self
            .ports
            .pre_tool_use(McpAppHookCall {
                bot_id,
                folder: &authority.working_directory,
                tool_name: &call.agent_tool_name,
                args: &args,
            })
            .await;
        let page_rule = match &page_rules {
            None => Some(PageRule::Unreadable),
            Some(rules) => {
                let subject = ApprovalRuleSubject {
                    connector: Some((call.server_id.clone(), call.remote_name.clone())),
                    host: approval_rule_host_of(&call.args),
                    bot_id: Some(bot_id.to_owned()),
                    ..ApprovalRuleSubject::default()
                };
                resolve_approval_rule(rules, &subject).map(|resolved| match resolved.decision {
                    ApprovalRuleDecision::Allow => PageRule::Allow,
                    ApprovalRuleDecision::Ask => PageRule::Ask,
                    ApprovalRuleDecision::Block => PageRule::Block,
                })
            }
        };
        let words = page_rules.as_deref().map(|rules| approval_text_rules_for(rules, bot_id)).unwrap_or_default();
        let bot = self.rule_facts(authority, grant, &live, call, &args, &words)?;
        Ok(McpAppToolFacts {
            permission: GateAccess::Full,
            approval: None,
            workspace_id: Some(authority.managed_home.workspace_id.clone()),
            hook: if hook == McpAppHookVerdict::Allow { McpAppHookVerdict::None } else { hook },
            page_rule,
            bot: Some(bot),
        })
    }

    /// The Bot's own rules for one app tool call (`mcpAppBotFacts`). A read is never classified, as
    /// for the Bot's own calls. A change meets the Bot's rules, the locked money and password rules
    /// included, and the rules page's words for this Bot.
    fn rule_facts(
        &self,
        authority: &BotRuntimeEffectiveAuthority,
        grant: &BotRuntimeMcpToolAuthority,
        live: &BotMcpRemoteTool,
        call: &McpAppToolCall,
        args: &Value,
        words: &[&ApprovalRule],
    ) -> Result<McpAppBotFacts, String> {
        if grant.effect != "mutating" {
            return Ok(McpAppBotFacts { mutating: false, ruled: McpAppBotRuled::Allowed, label: None });
        }
        let described = BotMcpRemoteTool {
            name: live.name.clone(),
            description: live.description.clone(),
            input_schema: None,
            output_schema: None,
            annotations: live.annotations.clone(),
            execution: None,
        };
        let grants = BTreeMap::from([(call.agent_tool_name.clone(), grant.clone())]);
        let serving = authority.connections.iter().find(|connection| connection.source_id == call.server_id);
        let facts = McpRuleFacts::new(serving, &grants, Some(&described));
        let Some(action) = describe_mcp_action(&call.agent_tool_name, args, &facts) else {
            return Ok(McpAppBotFacts { mutating: true, ruled: McpAppBotRuled::Ask, label: None });
        };
        let of = |decision: ApprovalRuleDecision| {
            words.iter().filter(move |rule| rule.decision == decision).map(|rule| page_text_bot_rule(rule))
        };
        let blocks: Vec<BotRule> = of(ApprovalRuleDecision::Block).collect();
        if !blocks.is_empty() {
            let hit = classify_bot_action(&action, &blocks).custom_rule_ids;
            if let Some(blocked) = blocks.into_iter().find(|rule| hit.contains(&rule.id)) {
                let label = Some(blocked.text.unwrap_or_default());
                return Ok(McpAppBotFacts { mutating: true, ruled: McpAppBotRuled::Block, label });
            }
        }
        let mut rules = self.ports.bot_rules(&authority.bot_id)?;
        rules.extend(of(ApprovalRuleDecision::Ask));
        let decision = decide_bot_rule(BotBaseline::Ask, &rules, &classify_bot_action(&action, &rules));
        Ok(McpAppBotFacts {
            mutating: true,
            ruled: if decision.ruled == BotRuled::HandOff { McpAppBotRuled::HandOff } else { McpAppBotRuled::Ask },
            label: decision.rule.map(|rule| bot_rule_label(rule.action_class, rule.text.as_deref(), None)),
        })
    }
}
