//! `createProposeGoalTool` (`propose-goal-tool.ts`): the suggestion of a keep-going goal goes through
//! the chat's `goalProposals.propose` (refused while a goal is at work or for an ineligible chat).

use std::sync::Arc;

use aiden_json::Value;

use super::{ToolSpec, TurnToolContext, WorkspaceTools};

impl WorkspaceTools {
    /// Whether the chat may be told to suggest a keep-going goal (`createProposeGoalTool`,
    /// llm-client.ts:3718). Goal rounds and a paired device's turns have the tool too, so the list
    /// stays the same in every turn; `turnArgsRefusal` answers their calls.
    pub(super) fn offers_goal_proposal(&self, chat_id: &str, turn: Option<&TurnToolContext<'_>>) -> bool {
        let this_turn = self.turn_audiences.of(chat_id);
        let meta = self.chats.get_meta(chat_id).ok().flatten();
        let temporary = meta.as_ref().and_then(|m| m.get("ephemeral")).and_then(Value::as_bool) == Some(true);
        let provider = turn.and_then(|turn| turn.model).map(|(id, _)| id);
        !temporary
            && !this_turn.bot
            && !this_turn.assistant
            && matches!(this_turn.usage_source.as_deref(), None | Some("chat"))
            && !provider.is_some_and(aiden_goals::core::is_acp_harness_provider)
            && aiden_goals::goal_loop_enabled()
            && !this_turn.excludes(aiden_chat_orchestration::goal::PROPOSE_GOAL_TOOL_NAME)
    }
}

pub(super) fn build_propose_goal_tool(chat_id: String, chats: Arc<aiden_chats::ChatStore>) -> ToolSpec {
    let schema = aiden_json::json!({
        "type": "object",
        "properties": {
            "objective": {
                "type": "string",
                "description": format!(
                    "What \"done\" means, as one line the person would recognise (up to {} characters), e.g. \"Get the test suite passing and write up what changed\".",
                    aiden_goals::MAX_GOAL_PROPOSAL_CHARS
                ),
            }
        },
        "required": ["objective"],
        "additionalProperties": false
    });
    let mut spec = ToolSpec::new(
        aiden_chat_orchestration::goal::PROPOSE_GOAL_TOOL_NAME,
        Arc::new(move |call, _signal| {
            let raw = call.arguments.get("objective").and_then(Value::as_str).unwrap_or_default();
            Ok(aiden_tools::seam::ToolResult::text(crate::turns::goal_engine::propose_goal_now(&chats, &chat_id, raw)))
        }),
    );
    spec.label = "Suggest a goal".to_owned();
    spec.description = aiden_goals::PROPOSE_GOAL_DESCRIPTION.to_owned();
    spec.parameters = schema;
    spec
}
