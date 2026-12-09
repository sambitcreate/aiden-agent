//! `propose_goal` agent tool (`main/services/goal/propose-goal-tool.ts`).

use std::sync::Arc;

use aiden_agent_core::{AgentTool, AgentToolResult, CancelSignal, ToolFailure, ToolUpdates};
use aiden_json::{Object, Value as AidenValue};
use async_trait::async_trait;

use crate::proposals::GoalProposals;
use crate::types::{MAX_GOAL_PROPOSAL_CHARS, PROPOSE_GOAL_TOOL_NAME};

pub const PROPOSE_GOAL_DESCRIPTION: &str = "Suggest a keep-going goal for this chat: the person sees a card \"Keep going until: <objective>\" with Start and Not now, and only their Start sets it. \
With a goal, Aiden keeps working in new rounds after each answer until the objective is met or the person is needed. \
Suggest one when the request is a multi-step outcome that will clearly take several answers (fix a failing suite, finish a migration), not for a question or a quick change. \
Suggest at most once per request; after Not now, don't suggest again unless the person asks. Carry on answering normally after suggesting.";

#[async_trait]
pub trait GoalProposer: Send + Sync {
    async fn propose(&self, chat_id: &str, objective: &str) -> Result<crate::types::GoalProposalView, String>;
}

#[async_trait]
impl GoalProposer for GoalProposals {
    async fn propose(&self, chat_id: &str, objective: &str) -> Result<crate::types::GoalProposalView, String> {
        GoalProposals::propose(self, chat_id, objective).await
    }
}

pub struct ProposeGoalTool {
    chat_id: String,
    proposer: Arc<dyn GoalProposer>,
    parameters: AidenValue,
}

impl ProposeGoalTool {
    pub fn new(chat_id: impl Into<String>, proposer: Arc<dyn GoalProposer>) -> Self {
        let desc = format!(
            "What \"done\" means, as one line the person would recognise (up to {MAX_GOAL_PROPOSAL_CHARS} characters), e.g. \"Get the test suite passing and write up what changed\"."
        );
        let schema_json = serde_json::json!({
            "type": "object",
            "properties": {
                "objective": {
                    "type": "string",
                    "description": desc,
                }
            },
            "required": ["objective"],
            "additionalProperties": false,
        });
        let parameters = serde_json::from_value(schema_json).unwrap_or(AidenValue::Null);
        Self { chat_id: chat_id.into(), proposer, parameters }
    }
}

#[async_trait]
impl AgentTool for ProposeGoalTool {
    fn name(&self) -> &str {
        PROPOSE_GOAL_TOOL_NAME
    }

    fn label(&self) -> &str {
        "Suggest a goal"
    }

    fn description(&self) -> &str {
        PROPOSE_GOAL_DESCRIPTION
    }

    fn parameters(&self) -> &AidenValue {
        &self.parameters
    }

    async fn execute(
        &self,
        _tool_call_id: &str,
        params: Object,
        _signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        let objective = params.get("objective").and_then(|v| v.as_str()).unwrap_or("");
        match self.proposer.propose(&self.chat_id, objective).await {
            Ok(proposal) => Ok(AgentToolResult::text(format!(
                "The person now sees \"Keep going until: {}\" with Start and Not now. Nothing starts unless they press Start. Don't repeat the suggestion; carry on with your answer.",
                proposal.objective
            ))),
            Err(err) => Ok(AgentToolResult::text(format!("The goal wasn't suggested: {err}"))),
        }
    }
}
