//! Goal IPC handler contract (`main/handlers/goals.ts`).

use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::loop_engine::{GoalLoop, SetGoalInput};
use crate::proposals::GoalProposals;
use crate::round_starter::StartTurnResult;
use crate::types::{GoalProposalView, GoalSource, GoalView, until_goal_objective};
use crate::window_rounds::GoalWindowView;

pub const GOAL_GET_CHANNEL: &str = "chats:goal:get";
pub const GOAL_SET_CHANNEL: &str = "chats:goal:set";
pub const GOAL_PAUSE_CHANNEL: &str = "chats:goal:pause";
pub const GOAL_RESUME_CHANNEL: &str = "chats:goal:resume";
pub const GOAL_CLEAR_CHANNEL: &str = "chats:goal:clear";
pub const GOAL_VIEW_CHANNEL: &str = "chats:goal:view";
pub const GOAL_START_WINDOW_ROUND_CHANNEL: &str = "chats:goal:startWindowRound";
pub const GOAL_DECLINE_WINDOW_ROUND_CHANNEL: &str = "chats:goal:declineWindowRound";
pub const GOAL_PROPOSAL_CHANNEL: &str = "chats:goal:proposal";
pub const GOAL_DISMISS_PROPOSAL_CHANNEL: &str = "chats:goal:dismissProposal";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalWindowRoundStartResult {
    pub stream_id: String,
    pub accepted: bool,
    pub started: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[async_trait]
pub trait GoalLoopPort: Send + Sync {
    fn get(&self, chat_id: &str) -> Option<GoalView>;
    async fn set(&self, chat_id: &str, input: SetGoalInput) -> Result<GoalView, String>;
    fn pause(&self, chat_id: &str) -> Option<GoalView>;
    async fn resume(&self, chat_id: &str) -> Result<Option<GoalView>, String>;
    fn clear(&self, chat_id: &str);
}

#[async_trait]
impl GoalLoopPort for Arc<GoalLoop> {
    fn get(&self, chat_id: &str) -> Option<GoalView> {
        GoalLoop::get(self, chat_id)
    }
    async fn set(&self, chat_id: &str, input: SetGoalInput) -> Result<GoalView, String> {
        GoalLoop::set(self, chat_id, input).await
    }
    fn pause(&self, chat_id: &str) -> Option<GoalView> {
        GoalLoop::pause(self, chat_id)
    }
    async fn resume(&self, chat_id: &str) -> Result<Option<GoalView>, String> {
        GoalLoop::resume(self, chat_id).await
    }
    fn clear(&self, chat_id: &str) {
        GoalLoop::clear(self, chat_id)
    }
}

pub trait GoalProposalsPort: Send + Sync {
    fn get(&self, chat_id: &str) -> Option<GoalProposalView>;
    fn dismiss(&self, chat_id: &str);
}

impl GoalProposalsPort for GoalProposals {
    fn get(&self, chat_id: &str) -> Option<GoalProposalView> {
        GoalProposals::get(self, chat_id)
    }
    fn dismiss(&self, chat_id: &str) {
        GoalProposals::dismiss(self, chat_id)
    }
}

#[async_trait]
pub trait GoalWindowRoundsPort: Send + Sync {
    fn report(&self, sender: &str, view: GoalWindowView) -> Result<(), String>;
    async fn start(&self, sender: &str, token: &str, stream_id: &str) -> Result<StartTurnResult, String>;
    fn decline(&self, sender: &str, token: &str) -> Result<(), String>;
}

pub trait ActiveDocumentGuard: Send + Sync {
    fn assert_active(&self, sender: &str) -> Result<(), String>;
}

pub struct GoalHandlers {
    loop_port: Arc<dyn GoalLoopPort>,
    guard: Arc<dyn ActiveDocumentGuard>,
    proposals: Option<Arc<dyn GoalProposalsPort>>,
    window_rounds: Option<Arc<dyn GoalWindowRoundsPort>>,
}

impl GoalHandlers {
    pub fn new(
        loop_port: Arc<dyn GoalLoopPort>,
        guard: Arc<dyn ActiveDocumentGuard>,
        proposals: Option<Arc<dyn GoalProposalsPort>>,
        window_rounds: Option<Arc<dyn GoalWindowRoundsPort>>,
    ) -> Self {
        Self { loop_port, guard, proposals, window_rounds }
    }

    pub fn registered_channels(&self) -> Vec<&'static str> {
        let mut channels =
            vec![GOAL_GET_CHANNEL, GOAL_SET_CHANNEL, GOAL_PAUSE_CHANNEL, GOAL_RESUME_CHANNEL, GOAL_CLEAR_CHANNEL];
        if self.proposals.is_some() {
            channels.push(GOAL_PROPOSAL_CHANNEL);
            channels.push(GOAL_DISMISS_PROPOSAL_CHANNEL);
        }
        if self.window_rounds.is_some() {
            channels.push(GOAL_VIEW_CHANNEL);
            channels.push(GOAL_START_WINDOW_ROUND_CHANNEL);
            channels.push(GOAL_DECLINE_WINDOW_ROUND_CHANNEL);
        }
        channels
    }

    pub async fn invoke(&self, channel: &str, sender: &str, arg: &Value) -> Result<Value, String> {
        match channel {
            GOAL_GET_CHANNEL => {
                let id = parse_chat_id(arg)?;
                let view = self.loop_port.get(id);
                serde_json::to_value(view).map_err(|e| e.to_string())
            }
            GOAL_SET_CHANNEL => {
                self.guard.assert_active(sender)?;
                let obj = parse_record(arg)?;
                let id = parse_chat_id(obj.get("chatId").unwrap_or(&Value::Null))?;
                let source_str =
                    obj.get("source").and_then(Value::as_str).ok_or_else(|| "Invalid goal source.".to_owned())?;
                let source = match GoalSource::parse(source_str) {
                    Some(s @ (GoalSource::Slash | GoalSource::Menu | GoalSource::Proposal | GoalSource::Until)) => s,
                    _ => return Err("Invalid goal source.".to_owned()),
                };
                let input = if source == GoalSource::Until {
                    let cmd = obj.get("check").and_then(Value::as_str).map(str::trim).unwrap_or("");
                    if cmd.is_empty() {
                        return Err("Name the check to run, for example /until npm test.".to_owned());
                    }
                    SetGoalInput { objective: until_goal_objective(cmd), source, check: Some(cmd.to_owned()) }
                } else {
                    let objective = obj
                        .get("objective")
                        .and_then(Value::as_str)
                        .ok_or_else(|| "Say what the goal is.".to_owned())?;
                    SetGoalInput { objective: objective.to_owned(), source, check: None }
                };
                let view = self.loop_port.set(id, input).await?;
                if let Some(p) = &self.proposals {
                    p.dismiss(id);
                }
                serde_json::to_value(view).map_err(|e| e.to_string())
            }
            GOAL_PROPOSAL_CHANNEL => {
                let Some(p) = &self.proposals else {
                    return Err("Unknown channel.".to_owned());
                };
                let id = parse_chat_id(arg)?;
                serde_json::to_value(p.get(id)).map_err(|e| e.to_string())
            }
            GOAL_DISMISS_PROPOSAL_CHANNEL => {
                let Some(p) = &self.proposals else {
                    return Err("Unknown channel.".to_owned());
                };
                self.guard.assert_active(sender)?;
                let obj = parse_record(arg)?;
                let id = parse_chat_id(obj.get("chatId").unwrap_or(&Value::Null))?;
                p.dismiss(id);
                Ok(Value::Null)
            }
            GOAL_PAUSE_CHANNEL => {
                self.guard.assert_active(sender)?;
                let obj = parse_record(arg)?;
                let id = parse_chat_id(obj.get("chatId").unwrap_or(&Value::Null))?;
                let view = self.loop_port.pause(id);
                serde_json::to_value(view).map_err(|e| e.to_string())
            }
            GOAL_RESUME_CHANNEL => {
                self.guard.assert_active(sender)?;
                let obj = parse_record(arg)?;
                let id = parse_chat_id(obj.get("chatId").unwrap_or(&Value::Null))?;
                let view = self.loop_port.resume(id).await?;
                serde_json::to_value(view).map_err(|e| e.to_string())
            }
            GOAL_CLEAR_CHANNEL => {
                self.guard.assert_active(sender)?;
                let obj = parse_record(arg)?;
                let id = parse_chat_id(obj.get("chatId").unwrap_or(&Value::Null))?;
                self.loop_port.clear(id);
                Ok(Value::Null)
            }
            GOAL_VIEW_CHANNEL => {
                let Some(wr) = &self.window_rounds else {
                    return Err("Unknown channel.".to_owned());
                };
                let obj = parse_record(arg)?;
                let focused = obj.get("focused").and_then(Value::as_bool).ok_or_else(|| "Invalid view.".to_owned())?;
                let chat_id = match obj.get("chatId") {
                    Some(Value::Null) => None,
                    Some(v) => Some(parse_chat_id(v)?.to_owned()),
                    None => return Err("Invalid chat.".to_owned()),
                };
                wr.report(sender, GoalWindowView { chat_id, focused })?;
                Ok(Value::Null)
            }
            GOAL_START_WINDOW_ROUND_CHANNEL => {
                let Some(wr) = &self.window_rounds else {
                    return Err("Unknown channel.".to_owned());
                };
                let obj = parse_record(arg)?;
                let tok = parse_token(obj.get("token").unwrap_or(&Value::Null))?;
                let stream_id = obj
                    .get("streamId")
                    .and_then(Value::as_str)
                    .filter(|s| is_safe_subagent_identifier(s))
                    .ok_or_else(|| "Invalid chat stream identifier.".to_owned())?;
                let res = wr.start(sender, tok, stream_id).await?;
                let out = match res {
                    StartTurnResult::Started { .. } => GoalWindowRoundStartResult {
                        stream_id: stream_id.to_owned(),
                        accepted: true,
                        started: true,
                        error: None,
                    },
                    StartTurnResult::Busy => GoalWindowRoundStartResult {
                        stream_id: stream_id.to_owned(),
                        accepted: true,
                        started: false,
                        error: Some("The chat is busy, so this keep-going round didn't start.".to_owned()),
                    },
                    StartTurnResult::Unavailable { reason, .. } => GoalWindowRoundStartResult {
                        stream_id: stream_id.to_owned(),
                        accepted: true,
                        started: false,
                        error: Some(reason),
                    },
                };
                serde_json::to_value(out).map_err(|e| e.to_string())
            }
            GOAL_DECLINE_WINDOW_ROUND_CHANNEL => {
                let Some(wr) = &self.window_rounds else {
                    return Err("Unknown channel.".to_owned());
                };
                let obj = parse_record(arg)?;
                let tok = parse_token(obj.get("token").unwrap_or(&Value::Null))?;
                wr.decline(sender, tok)?;
                Ok(Value::Null)
            }
            _ => Err(format!("Unknown channel: {channel}")),
        }
    }
}

fn parse_record(value: &Value) -> Result<&serde_json::Map<String, Value>, String> {
    value.as_object().ok_or_else(|| "Invalid request.".to_owned())
}

fn parse_chat_id(value: &Value) -> Result<&str, String> {
    let s = value.as_str().ok_or_else(|| "Invalid chat.".to_owned())?;
    if s.is_empty() || s.len() > 200 {
        return Err("Invalid chat.".to_owned());
    }
    Ok(s)
}

fn parse_token(value: &Value) -> Result<&str, String> {
    let s = value.as_str().ok_or_else(|| "Invalid round.".to_owned())?;
    if s.is_empty() || s.len() > 100 {
        return Err("Invalid round.".to_owned());
    }
    Ok(s)
}

pub fn is_safe_subagent_identifier(value: &str) -> bool {
    let len = value.len();
    if len == 0 || len > 128 {
        return false;
    }
    let mut chars = value.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_alphanumeric() {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':' | '-'))
}
