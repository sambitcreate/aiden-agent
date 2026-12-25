//! `bot_list_rules` (`main/services/bot-runtime/bot-rules-tool.ts`): what a Bot may do, read by the
//! Bot itself. Read only, and `ingress` keeps it off peer, Bot-message and chat-bridged turns.

use std::sync::Arc;

use aiden_json::{Value, json};
use aiden_tools::seam::{ReplayPolicy, ToolError, ToolResult, ToolSpec};

use super::types::BotRule;

/// `BOT_LIST_RULES_TOOL_NAME`.
pub const BOT_LIST_RULES_TOOL_NAME: &str = "bot_list_rules";

/// Which capabilities the Bot has on this turn.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BotRulesCapabilities {
    /// Web search.
    pub web: bool,
    /// Shell commands.
    pub shell: bool,
    /// Its own browser.
    pub browser: bool,
    /// Its own computer, once it has one.
    pub computer: bool,
    /// The person's computer.
    pub computer_use: bool,
    /// Routines.
    pub schedules: bool,
    /// Helpers.
    pub subagents: bool,
    /// Task tracking.
    pub tasks: bool,
}

/// `BotRulesSnapshot`.
#[derive(Debug, Clone)]
pub struct BotRulesSnapshot {
    /// `full` or `custom`.
    pub access_mode: String,
    /// The approval mode in force.
    pub approval_mode: String,
    /// What is on.
    pub capabilities: BotRulesCapabilities,
    /// How its files are scoped.
    pub file_mode: String,
    /// How many folders its file tools reach.
    pub file_locations: usize,
    /// Granted connector tools.
    pub mcp_tools: usize,
    /// Granted skills.
    pub skills: usize,
    /// Its rules: locked, built-in, then the person's own.
    pub rules: Vec<BotRule>,
}

impl BotRulesSnapshot {
    fn to_value(&self) -> Result<Value, ToolError> {
        let on = &self.capabilities;
        let count = |count: usize| Value::Number(count as f64);
        let rules = serde_json::to_string(&self.rules).map_err(|error| ToolError::new(error.to_string()))?;
        let rules = aiden_json::parse(&rules).map_err(|error| ToolError::new(error.to_string()))?;
        Ok(json!({
            "accessMode": self.access_mode.as_str(),
            "approvalMode": self.approval_mode.as_str(),
            "capabilities": {
                "web": on.web,
                "shell": on.shell,
                "browser": on.browser,
                "computer": on.computer,
                "computerUse": on.computer_use,
                "schedules": on.schedules,
                "subagents": on.subagents,
                "tasks": on.tasks,
            },
            "fileScope": { "mode": self.file_mode.as_str(), "locationCount": count(self.file_locations) },
            "mcpToolCount": count(self.mcp_tools),
            "skillCount": count(self.skills),
            "rules": rules,
        }))
    }
}

/// `createBotListRulesTool`: `read` runs on every call, so a rule changed mid-run is seen.
pub fn bot_list_rules_tool(read: impl Fn() -> Result<BotRulesSnapshot, String> + Send + Sync + 'static) -> ToolSpec {
    let mut spec = ToolSpec::new(
        BOT_LIST_RULES_TOOL_NAME,
        Arc::new(move |_call, signal| {
            if signal.is_some_and(aiden_approvals::coordinator::AbortSignal::aborted) {
                return Err(ToolError { message: "Rules lookup was cancelled.".to_owned(), aborted: true });
            }
            let snapshot = read().map_err(ToolError::new)?;
            Ok(ToolResult::text(aiden_json::to_string(&snapshot.to_value()?)))
        }),
    );
    "List Bot rules & capabilities".clone_into(&mut spec.label);
    "Read this Bot's own effective access mode, enabled capabilities, file scope, tool/skill counts, and active approval rules."
        .clone_into(&mut spec.description);
    spec.parameters = json!({ "type": "object", "properties": {}, "additionalProperties": false });
    spec.replay = Some(ReplayPolicy::Safe);
    spec
}
