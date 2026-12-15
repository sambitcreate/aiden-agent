//! Turn queue and dispatch gates for Telegram-originated prompts.
//! Port of `main/services/telegram/telegram-queue.ts`.

use std::collections::VecDeque;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Maximum number of queued turns per Telegram profile queue.
pub const MAX_TELEGRAM_QUEUE_TURNS: usize = 20;
/// Maximum serialized byte size of the queue.
pub const MAX_TELEGRAM_QUEUE_BYTES: usize = 32 * 1024 * 1024;

/// Error returned when a Telegram queue enqueue or edit exceeds capacity.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
#[error("{0}")]
pub struct TelegramQueueCapacityError(pub String);

/// Queue lane precedence: `Control > Priority > Default`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum QueueLane {
    Control,
    Priority,
    Default,
}

/// Immutable routing identity captured when a Telegram update is accepted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelegramBotBindingSnapshot {
    pub bot_id: String,
    pub profile: String,
    pub chat_id: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<i64>,
    pub owner_user_id: i64,
    pub workspace_id: String,
    pub backing_workspace_id: String,
    pub backing_chat_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
}

/// Opaque skill selection captured with a queued turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelegramSkillInvocation {
    pub workspace_id: String,
    pub invocation_id: String,
}

/// Attachment carried on a queued Telegram turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelegramAttachment {
    pub id: String,
    pub name: String,
    pub mime_type: String,
    pub kind: String,
    pub size: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// One queued Telegram turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueuedTelegramTurn {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
    pub lane: QueueLane,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dispatch_next: bool,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skill_invocation: Option<TelegramSkillInvocation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attachments: Option<Vec<TelegramAttachment>>,
    pub chat_id: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_message_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_media_group_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<i64>,
    pub owner_user_id: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_username: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub has_voice_input: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub binding: Option<TelegramBotBindingSnapshot>,
}

impl QueuedTelegramTurn {
    pub fn simple(lane: QueueLane, text: impl Into<String>, chat_id: i64) -> Self {
        Self {
            id: None,
            lane,
            dispatch_next: false,
            text: text.into(),
            skill_invocation: None,
            attachments: None,
            chat_id,
            source_message_id: None,
            source_media_group_id: None,
            thread_id: None,
            owner_user_id: chat_id,
            from_username: None,
            workspace_id: None,
            has_voice_input: false,
            binding: None,
        }
    }
}

/// Assert that a turn list fits within count and serialized byte ceilings.
pub fn assert_telegram_queue_capacity(turns: &[QueuedTelegramTurn]) -> Result<(), TelegramQueueCapacityError> {
    if turns.len() > MAX_TELEGRAM_QUEUE_TURNS {
        return Err(TelegramQueueCapacityError(
            "The Telegram queue is full. Remove a queued prompt or use /stop before sending more.".to_owned(),
        ));
    }
    let bytes = serde_json::to_vec(turns).map(|v| v.len()).unwrap_or(usize::MAX);
    if bytes > MAX_TELEGRAM_QUEUE_BYTES {
        return Err(TelegramQueueCapacityError(
            "The Telegram queue is full. Remove a queued prompt or use /stop before sending more.".to_owned(),
        ));
    }
    Ok(())
}

/// Gate callbacks checked before dispatching non-control lanes.
pub trait TelegramQueueGates: Send + Sync {
    fn is_active(&self) -> bool;
    fn has_pending_dispatch(&self) -> bool;
}

/// Three-lane cooperative Telegram turn queue.
pub struct TelegramQueue {
    gates: Arc<dyn TelegramQueueGates>,
    control: VecDeque<QueuedTelegramTurn>,
    priority: VecDeque<QueuedTelegramTurn>,
    default: VecDeque<QueuedTelegramTurn>,
    next_id: u64,
}

impl TelegramQueue {
    pub fn new(gates: Arc<dyn TelegramQueueGates>) -> Self {
        Self { gates, control: VecDeque::new(), priority: VecDeque::new(), default: VecDeque::new(), next_id: 1 }
    }

    pub fn enqueue(&mut self, turn: QueuedTelegramTurn) -> Result<QueuedTelegramTurn, TelegramQueueCapacityError> {
        if let Some(msg_id) = turn.source_message_id
            && let Some(dup) = self.find_by_source(turn.chat_id, msg_id, turn.thread_id, turn.binding.as_ref())
        {
            return Ok(dup.clone());
        }
        let mut candidate = self.list();
        candidate.push(turn.clone());
        assert_telegram_queue_capacity(&candidate)?;

        let mut accepted = turn;
        if accepted.id.is_none() {
            accepted.id = Some(self.next_id);
            self.next_id += 1;
        }
        match accepted.lane {
            QueueLane::Control => self.control.push_back(accepted.clone()),
            QueueLane::Priority => {
                if accepted.dispatch_next {
                    self.priority.push_front(accepted.clone());
                } else {
                    self.priority.push_back(accepted.clone());
                }
            }
            QueueLane::Default => self.default.push_back(accepted.clone()),
        }
        Ok(accepted)
    }

    pub fn size(&self) -> usize {
        self.control.len() + self.priority.len() + self.default.len()
    }

    pub fn is_empty(&self) -> bool {
        self.size() == 0
    }

    pub fn peek(&self) -> Option<&QueuedTelegramTurn> {
        if self.is_empty() {
            return None;
        }
        if let Some(c) = self.control.front() {
            return Some(c);
        }
        if self.gates.is_active() || self.gates.has_pending_dispatch() {
            return None;
        }
        self.priority.front().or_else(|| self.default.front())
    }

    pub fn dequeue(&mut self) -> Option<QueuedTelegramTurn> {
        if self.is_empty() {
            return None;
        }
        if !self.control.is_empty() {
            return self.control.pop_front();
        }
        if self.gates.is_active() || self.gates.has_pending_dispatch() {
            return None;
        }
        if !self.priority.is_empty() {
            return self.priority.pop_front();
        }
        self.default.pop_front()
    }

    pub fn clear(&mut self) {
        self.control.clear();
        self.priority.clear();
        self.default.clear();
    }

    pub fn list(&self) -> Vec<QueuedTelegramTurn> {
        let mut out = Vec::with_capacity(self.size());
        out.extend(self.control.iter().cloned());
        out.extend(self.priority.iter().cloned());
        out.extend(self.default.iter().cloned());
        out
    }

    pub fn find(&self, id: u64) -> Option<&QueuedTelegramTurn> {
        self.control.iter().chain(self.priority.iter()).chain(self.default.iter()).find(|t| t.id == Some(id))
    }

    pub fn find_by_source(
        &self,
        chat_id: i64,
        message_id: i64,
        thread_id: Option<i64>,
        binding: Option<&TelegramBotBindingSnapshot>,
    ) -> Option<&QueuedTelegramTurn> {
        self.control.iter().chain(self.priority.iter()).chain(self.default.iter()).find(|turn| {
            turn.chat_id == chat_id
                && turn.source_message_id == Some(message_id)
                && turn.thread_id == thread_id
                && match (binding, &turn.binding) {
                    (None, None) => true,
                    (Some(a), Some(b)) => {
                        b.bot_id == a.bot_id
                            && b.profile == a.profile
                            && b.chat_id == a.chat_id
                            && b.thread_id == a.thread_id
                            && b.owner_user_id == a.owner_user_id
                            && b.backing_chat_id == a.backing_chat_id
                    }
                    _ => false,
                }
        })
    }

    pub fn remove(&mut self, id: u64) -> Option<QueuedTelegramTurn> {
        for lane in [&mut self.control, &mut self.priority, &mut self.default] {
            if let Some(pos) = lane.iter().position(|t| t.id == Some(id)) {
                return lane.remove(pos);
            }
        }
        None
    }

    pub fn set_priority(&mut self, id: u64, enabled: bool) -> bool {
        let Some(mut item) = self.remove(id) else {
            return false;
        };
        item.lane = if enabled { QueueLane::Priority } else { QueueLane::Default };
        if enabled {
            self.priority.push_back(item);
        } else {
            self.default.push_back(item);
        }
        true
    }

    pub fn replace(
        &mut self,
        id: u64,
        mut replacement: QueuedTelegramTurn,
    ) -> Result<bool, TelegramQueueCapacityError> {
        let all = self.list();
        let Some(existing_lane) = all.iter().find(|t| t.id == Some(id)).map(|t| t.lane) else {
            return Ok(false);
        };
        replacement.id = Some(id);
        replacement.lane = existing_lane;
        let candidate: Vec<QueuedTelegramTurn> =
            all.into_iter().map(|t| if t.id == Some(id) { replacement.clone() } else { t }).collect();
        let bytes = serde_json::to_vec(&candidate).map(|v| v.len()).unwrap_or(usize::MAX);
        if bytes > MAX_TELEGRAM_QUEUE_BYTES {
            return Err(TelegramQueueCapacityError(
                "The Telegram queue is full. Remove attachments before editing this prompt.".to_owned(),
            ));
        }
        for lane in [&mut self.control, &mut self.priority, &mut self.default] {
            if let Some(slot) = lane.iter_mut().find(|t| t.id == Some(id)) {
                *slot = replacement;
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn drain_control(&mut self) -> Vec<QueuedTelegramTurn> {
        self.control.drain(..).collect()
    }
}

/// Classify an inbound message into a queue lane.
pub fn classify_message(text: &str) -> QueueLane {
    if text.trim().starts_with('/') { QueueLane::Control } else { QueueLane::Default }
}
