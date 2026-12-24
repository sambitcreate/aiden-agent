//! What a Bot reads about itself (`bot-tool-sources-main.ts`): its own spending through
//! `aiden_usage`, and its access and rules through `bot_list_rules`. Never this computer's totals,
//! another Bot's spending or the global limits.

use std::sync::{Arc, Mutex, PoisonError};

use aiden_agent_core::tool::SpecTool;
use aiden_approvals::approval_mode::effective_approval_mode;
use aiden_bot_runtime::bot_tool_policy::BotToolFacts;
use aiden_bot_runtime::tools::{BotToolCandidate, BotToolReplay};
use aiden_bots::rules::store::BotRuleStore;
use aiden_bots::rules::tool::{BotRulesCapabilities, BotRulesSnapshot, bot_list_rules_tool};
use aiden_chat_orchestration::app_tools::usage::{UsagePort, aiden_usage_tool};
use aiden_config::PortableConfigStores;
use aiden_json::{Value, json};
use aiden_limits::spending::spending_status_to_value;
use aiden_limits::spending_core::ScopeKind;

use crate::turns::generation::PiRuntime;

/// Where a Bot's answers come from.
pub(super) struct SelfReadout {
    pub bot_id: String,
    pub pi_runtime: Arc<Mutex<Option<PiRuntime>>>,
    pub rules: Arc<BotRuleStore>,
    pub stores: Arc<PortableConfigStores>,
}

/// One Bot's own spending.
struct OwnSpending {
    bot_id: String,
    pi_runtime: Arc<Mutex<Option<PiRuntime>>>,
}

impl UsagePort for OwnSpending {
    fn summary(&self, _range: &str) -> Result<Value, String> {
        Ok(json!({ "scope": "bot", "botId": self.bot_id.as_str() }))
    }

    fn spending(&self) -> Result<Value, String> {
        let runtime = self.pi_runtime.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let bridge = runtime.and_then(|pi| pi.usage_limit_bridge()).ok_or("Aiden is still starting. Try again.")?;
        let spending = &bridge.limits.spending;
        let status = spending.status(ScopeKind::Bot, &self.bot_id).map_err(|error| error.to_string())?;
        let own = spending.own_bot_limit(&self.bot_id).map_err(|error| error.to_string())?;
        Ok(json!({
            "bot": status.as_ref().map_or(Value::Null, spending_status_to_value),
            "ownBotLimit": own.flatten().map_or(Value::Null, Value::Number),
        }))
    }
}

/// The two tools, for the access this turn was admitted with.
pub(super) fn self_readout_candidates(from: SelfReadout, facts: &BotToolFacts) -> [BotToolCandidate; 2] {
    let SelfReadout { bot_id, pi_runtime, rules, stores } = from;
    let usage = aiden_usage_tool(Arc::new(OwnSpending { bot_id: bot_id.clone(), pi_runtime }));
    let facts = facts.clone();
    let list = bot_list_rules_tool(move || {
        let authority = &facts.authority;
        let document = stores.settings.load().map_err(|error| error.to_string())?;
        Ok(BotRulesSnapshot {
            access_mode: authority.access_mode.clone(),
            approval_mode: effective_approval_mode(document.get("settings"), true).as_str().to_owned(),
            capabilities: BotRulesCapabilities {
                web: authority.has("web"),
                shell: authority.shell_enabled,
                browser: authority.has("browser"),
                computer: authority.has("computer") && facts.has_computer,
                computer_use: authority.has("computer_use"),
                schedules: authority.has("schedules"),
                subagents: authority.has("subagents"),
                tasks: authority.has("tasks"),
            },
            file_mode: authority.files_mode.clone(),
            file_locations: facts.file_locations,
            mcp_tools: (facts.mcp_tools)().map_err(|error| error.to_string())?.len(),
            skills: (facts.skill_tool_names)().map_err(|error| error.to_string())?.len(),
            rules: rules.rules(&bot_id).map_err(|error| error.to_string())?,
        })
    });
    [usage, list].map(|spec| BotToolCandidate::new(Arc::new(SpecTool(spec)), Some(BotToolReplay::Safe)))
}
