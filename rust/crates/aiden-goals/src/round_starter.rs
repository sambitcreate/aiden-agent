//! Goal round starter (`main/services/goal/goal-round-starter.ts`).

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::round_start::{OwedTurnContext, OwedTurnStartOptions, OwedTurnStartParams, goal_round_start_request};
use crate::window_rounds::GoalWindowRoundResult;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentNoticeV1 {
    pub version: u8,
    pub source: String,
    pub tone: String,
    pub title: String,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outside: Option<bool>,
}

pub fn make_goal_notice(title: &str, summary: &str) -> AgentNoticeV1 {
    AgentNoticeV1 {
        version: 1,
        source: "goal".to_owned(),
        tone: "info".to_owned(),
        title: notice_line(title, 80),
        summary: notice_line(summary, 240),
        outside: None,
    }
}

fn notice_line(value: &str, max_chars: usize) -> String {
    let cleaned: String = value.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let line = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let chars: Vec<char> = line.chars().collect();
    if chars.len() <= max_chars {
        line
    } else {
        let mut s: String = chars[..max_chars.saturating_sub(1)].iter().collect();
        let trimmed = s.trim_end().to_owned();
        s = trimmed;
        s.push('…');
        s
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartTurnResult {
    Started { stream_id: String, message_id: Option<String> },
    Busy,
    Unavailable { reason: String, message_id: Option<String> },
}

pub type RoundStillCurrent = Arc<dyn Fn() -> bool + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalRoundMessage {
    pub text: String,
    pub notice: AgentNoticeV1,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatGenerationOwner {
    pub document_id: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowRoundOwner {
    pub owner: ChatGenerationOwner,
    pub stream_id: String,
}

#[derive(Clone)]
pub struct WindowRoundPayload {
    pub context: OwedTurnContext,
    pub round: Option<GoalRoundMessage>,
    pub is_current: RoundStillCurrent,
    pub outcome: Arc<Mutex<Option<StartTurnResult>>>,
}

impl WindowRoundPayload {
    pub fn new(context: OwedTurnContext, round: Option<GoalRoundMessage>, is_current: RoundStillCurrent) -> Self {
        Self { context, round, is_current, outcome: Arc::new(Mutex::new(None)) }
    }

    pub fn set_outcome(&self, result: StartTurnResult) {
        *self.outcome.lock().unwrap_or_else(|e| e.into_inner()) = Some(result);
    }

    pub fn take_outcome(&self) -> Option<StartTurnResult> {
        self.outcome.lock().unwrap_or_else(|e| e.into_inner()).take()
    }
}

pub trait GoalRoundLease: Send + Sync {
    fn is_active(&self) -> bool;
    fn reserve_append_payload(&self, bytes: usize);
    fn settle_async_work(&self);
    fn release(&self);
}

pub struct AppendNoticeOptions {
    pub provider_id: String,
    pub model: String,
    pub expected_workspace_id: Option<String>,
    pub is_current: RoundStillCurrent,
}

#[async_trait]
pub trait GoalRoundStarterDeps: Send + Sync {
    async fn offer(&self, chat_id: &str, payload: WindowRoundPayload) -> GoalWindowRoundResult;
    fn new_stream_id(&self) -> String;
    fn attended_turn_owner(&self, chat_id: &str, stream_id: &str) -> ChatGenerationOwner;
    fn begin_chat_turn(&self, chat_id: &str, stream_id: &str, owner_id: &str) -> Option<Arc<dyn GoalRoundLease>>;
    async fn append_message(
        &self,
        chat_id: &str,
        text: &str,
        notice: &AgentNoticeV1,
        options: AppendNoticeOptions,
    ) -> Result<Option<String>, String>;
    async fn start(
        &self,
        stream_id: &str,
        params: OwedTurnStartParams,
        owner: ChatGenerationOwner,
        options: OwedTurnStartOptions,
    ) -> Result<bool, String>;
    fn transcript_changed(&self, chat_id: &str);
    fn log(&self, message: &str, error: &str);
}

pub struct GoalRoundStarter {
    deps: Arc<dyn GoalRoundStarterDeps>,
}

impl GoalRoundStarter {
    pub fn new(deps: Arc<dyn GoalRoundStarterDeps>) -> Self {
        Self { deps }
    }

    pub async fn start_attended_round(
        &self,
        chat_id: &str,
        context: &OwedTurnContext,
        message: Option<&GoalRoundMessage>,
        window: Option<WindowRoundOwner>,
        is_current: Option<RoundStillCurrent>,
    ) -> StartTurnResult {
        let is_current = is_current.unwrap_or_else(|| Arc::new(|| true));
        let (stream_id, owner) = match window {
            Some(w) => (w.stream_id, w.owner),
            None => {
                let sid = self.deps.new_stream_id();
                let own = self.deps.attended_turn_owner(chat_id, &sid);
                (sid, own)
            }
        };
        let Some(lease) = self.deps.begin_chat_turn(chat_id, &stream_id, &owner.document_id) else {
            return StartTurnResult::Busy;
        };

        let mut message_id: Option<String> = None;
        if let Some(msg) = message {
            lease.reserve_append_payload(msg.text.len() + 1_024);
            let lease_c = Arc::clone(&lease);
            let is_cur_c = Arc::clone(&is_current);
            let combined: RoundStillCurrent = Arc::new(move || lease_c.is_active() && is_cur_c());
            match self
                .deps
                .append_message(
                    chat_id,
                    &msg.text,
                    &msg.notice,
                    AppendNoticeOptions {
                        provider_id: context.provider_id.clone(),
                        model: context.model.clone(),
                        expected_workspace_id: context.workspace_id.clone(),
                        is_current: combined,
                    },
                )
                .await
            {
                Ok(id) => {
                    message_id = id;
                    self.deps.transcript_changed(chat_id);
                }
                Err(err) => {
                    lease.release();
                    lease.settle_async_work();
                    self.deps.log("A keep-going round could not start.", &err);
                    return StartTurnResult::Unavailable { reason: err, message_id };
                }
            }
        }
        lease.settle_async_work();
        if !is_current() {
            lease.release();
            return StartTurnResult::Unavailable {
                reason: "The goal changed before the round began.".to_owned(),
                message_id,
            };
        }
        let request = goal_round_start_request(chat_id, context, &stream_id);
        match self.deps.start(&stream_id, request.params, owner, request.options).await {
            Ok(true) => StartTurnResult::Started { stream_id, message_id },
            Ok(false) => {
                lease.release();
                StartTurnResult::Unavailable { reason: "The round stopped before it began.".to_owned(), message_id }
            }
            Err(err) => {
                lease.release();
                lease.settle_async_work();
                self.deps.log("A keep-going round could not start.", &err);
                StartTurnResult::Unavailable { reason: err, message_id }
            }
        }
    }

    pub async fn start_goal_round(
        &self,
        chat_id: &str,
        context: &OwedTurnContext,
        round: Option<&GoalRoundMessage>,
        is_current: RoundStillCurrent,
    ) -> StartTurnResult {
        let payload = WindowRoundPayload::new(context.clone(), round.cloned(), Arc::clone(&is_current));
        let in_window = self.deps.offer(chat_id, payload.clone()).await;
        if in_window != GoalWindowRoundResult::NoWindow {
            if let Some(outcome) = payload.take_outcome() {
                return outcome;
            }
            return match in_window {
                GoalWindowRoundResult::Busy => StartTurnResult::Busy,
                _ => StartTurnResult::Unavailable { reason: "The round could not start.".to_owned(), message_id: None },
            };
        }
        if !is_current() {
            return StartTurnResult::Unavailable {
                reason: "The goal changed before the round began.".to_owned(),
                message_id: None,
            };
        }
        self.start_attended_round(chat_id, context, round, None, Some(is_current)).await
    }
}
