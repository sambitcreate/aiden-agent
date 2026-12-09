//! Decoupled goal turn hooks (`main/services/goal/goal-turn-hooks.ts`).

use std::sync::{Arc, RwLock};

use async_trait::async_trait;

use crate::round_start::OwedTurnContext;
use crate::round_starter::{GoalRoundMessage, StartTurnResult};
use crate::types::GoalProposalView;

#[derive(Debug, Clone)]
pub struct GoalRunSettled {
    pub chat_id: String,
    pub stream_id: String,
    pub context: Option<OwedTurnContext>,
    pub stopped: bool,
    pub failed: bool,
}

#[async_trait]
pub trait GoalTurnHooks: Send + Sync {
    fn kickoff(&self, chat_id: &str) -> Option<String>;
    fn reminder(&self, chat_id: &str) -> Option<String>;
    fn objective(&self, chat_id: &str) -> Option<String>;
    fn run_settled(&self, event: GoalRunSettled);
    fn chat_deleted(&self, chat_id: &str);
    fn access_changed(&self, chat_ids: &[String]);
    fn move_refusal(&self, chat_id: &str) -> Option<String>;
    async fn notice_round(&self, chat_id: &str, notice: Option<GoalRoundMessage>) -> Option<StartTurnResult>;
    fn window_tool_refused(&self, chat_id: &str);
    async fn propose_goal(&self, chat_id: &str, objective: &str) -> Result<GoalProposalView, String>;
}

struct NoopGoalTurnHooks;

#[async_trait]
impl GoalTurnHooks for NoopGoalTurnHooks {
    fn kickoff(&self, _chat_id: &str) -> Option<String> {
        None
    }
    fn reminder(&self, _chat_id: &str) -> Option<String> {
        None
    }
    fn objective(&self, _chat_id: &str) -> Option<String> {
        None
    }
    fn run_settled(&self, _event: GoalRunSettled) {}
    fn chat_deleted(&self, _chat_id: &str) {}
    fn access_changed(&self, _chat_ids: &[String]) {}
    fn move_refusal(&self, _chat_id: &str) -> Option<String> {
        None
    }
    async fn notice_round(&self, _chat_id: &str, _notice: Option<GoalRoundMessage>) -> Option<StartTurnResult> {
        None
    }
    fn window_tool_refused(&self, _chat_id: &str) {}
    async fn propose_goal(&self, _chat_id: &str, _objective: &str) -> Result<GoalProposalView, String> {
        Err("Keep-going goals aren't available yet.".to_owned())
    }
}

static HOOKS: std::sync::LazyLock<RwLock<Arc<dyn GoalTurnHooks>>> =
    std::sync::LazyLock::new(|| RwLock::new(Arc::new(NoopGoalTurnHooks)));

pub fn goal_turn_hooks() -> Arc<dyn GoalTurnHooks> {
    Arc::clone(&HOOKS.read().unwrap_or_else(|e| e.into_inner()))
}

pub fn install_goal_turn_hooks(hooks: Arc<dyn GoalTurnHooks>) {
    *HOOKS.write().unwrap_or_else(|e| e.into_inner()) = hooks;
}
