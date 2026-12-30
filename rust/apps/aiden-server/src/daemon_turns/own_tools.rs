//! The tools a workspace turn answers itself: its visuals, `advisor` and `load_tools`. They run behind the same
//! checks as every other tool: hooks and approval come first, because each of them can send what a
//! chat holds somewhere else.

use std::sync::Arc;

use aiden_chat_orchestration::prompt::LOAD_TOOLS_TOOL_NAME;
use aiden_extensions::advisor::ADVISOR_TOOL_NAME;
use aiden_pi_ai::types::{Message, ToolCall};

use super::advisor::TurnAdvisor;
use super::on_demand::TurnOnDemand;
use super::{AuthorityCheck, DaemonGenerationRun, ToolCallExecution, TurnVisuals};

/// One call of a tool the turn answers itself.
pub(super) struct OwnToolCall<'a> {
    pub(super) chat_id: &'a str,
    pub(super) tc: &'a ToolCall,
    pub(super) run: &'a Arc<DaemonGenerationRun>,
    pub(super) messages: &'a [Message],
    /// What the turn draws with. `None` when nobody sees it (`aiden run`).
    pub(super) visuals: Option<&'a TurnVisuals>,
    pub(super) advisor: Option<&'a TurnAdvisor>,
    pub(super) on_demand: Option<&'a TurnOnDemand>,
    /// Whether the turn may still act, checked again after a consultation.
    pub(super) authority: &'a AuthorityCheck<'a>,
}

impl OwnToolCall<'_> {
    /// The answer, or `None` when it is no tool of the turn's own. `Err` ends the turn: it was stopped,
    /// or it may no longer act.
    pub(super) async fn answer(self) -> Result<Option<ToolCallExecution>, String> {
        if let Some(advisor) = self.advisor.filter(|_| self.tc.name == ADVISOR_TOOL_NAME) {
            let answer = advisor.consult(self.tc, self.messages, &self.run.cancel).await;
            (self.authority)().await?;
            return Ok(Some(answer));
        }
        if let Some(on_demand) = self.on_demand.filter(|_| self.tc.name == LOAD_TOOLS_TOOL_NAME) {
            return Ok(Some(on_demand.answer(self.tc, self.messages).await));
        }
        match self.visuals {
            Some(visuals) => visuals.answer(self.chat_id, self.tc, &self.run.cancel).await,
            None => Ok(None),
        }
    }
}
