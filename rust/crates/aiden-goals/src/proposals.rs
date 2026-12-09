//! Agent-suggested goals (`main/services/goal/goal-proposals.ts`).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;

use crate::types::{GoalProposalView, validate_goal_proposal};

#[async_trait]
pub trait GoalProposalsDeps: Send + Sync {
    fn now(&self) -> i64;
    fn on_change(&self, chat_id: &str, proposal: Option<GoalProposalView>);
    async fn refusal(&self, chat_id: &str) -> Option<String>;
}

pub struct GoalProposals {
    deps: Arc<dyn GoalProposalsDeps>,
    proposals: Mutex<BTreeMap<String, GoalProposalView>>,
}

impl GoalProposals {
    pub fn new(deps: Arc<dyn GoalProposalsDeps>) -> Self {
        Self { deps, proposals: Mutex::new(BTreeMap::new()) }
    }

    pub fn get(&self, chat_id: &str) -> Option<GoalProposalView> {
        self.proposals.lock().unwrap_or_else(|e| e.into_inner()).get(chat_id).cloned()
    }

    pub async fn propose(&self, chat_id: &str, objective: &str) -> Result<GoalProposalView, String> {
        let valid = validate_goal_proposal(objective)?;
        if let Some(refusal) = self.deps.refusal(chat_id).await {
            return Err(refusal);
        }
        let proposal = GoalProposalView { chat_id: chat_id.to_owned(), objective: valid, proposed_at: self.deps.now() };
        {
            let mut guard = self.proposals.lock().unwrap_or_else(|e| e.into_inner());
            guard.insert(chat_id.to_owned(), proposal.clone());
        }
        self.deps.on_change(chat_id, Some(proposal.clone()));
        Ok(proposal)
    }

    pub fn dismiss(&self, chat_id: &str) {
        let removed = {
            let mut guard = self.proposals.lock().unwrap_or_else(|e| e.into_inner());
            guard.remove(chat_id).is_some()
        };
        if removed {
            self.deps.on_change(chat_id, None);
        }
    }
}
