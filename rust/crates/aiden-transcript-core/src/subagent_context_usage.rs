//! Live child context-window readings (`renderer/shared/subagent-context-usage.ts` and
//! `renderer/lib/subagent-context-usage-store.ts`). A presentation side channel: never part of a
//! durable snapshot, bounded, never persisted, shown only for runs that are still active.

use std::sync::Arc;

use aiden_subagents::safe_text::is_safe_subagent_identifier;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::subagent_view::SubagentViewState;

/// `SubagentContextUsageV1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentContextUsageV1 {
    pub tokens: u64,
    pub window: u64,
}

/// `SubagentContextUsageNotification` (`chat:subagent-context`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentContextUsageNotification {
    pub stream_id: String,
    pub chat_id: String,
    pub run_id: String,
    pub usage: SubagentContextUsageV1,
}

const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

/// `subagentContextUsageFromReport`.
pub fn subagent_context_usage_from_report(
    reported_total: f64,
    context_window: Option<f64>,
) -> Option<SubagentContextUsageV1> {
    let window = context_window?;
    if !window.is_finite() || window < 1.0 || !reported_total.is_finite() || reported_total <= 0.0 {
        return None;
    }
    Some(SubagentContextUsageV1 {
        tokens: reported_total.floor().min(MAX_SAFE_INTEGER) as u64,
        window: window.floor().min(MAX_SAFE_INTEGER) as u64,
    })
}

fn non_negative_integer(value: &Value) -> Option<u64> {
    let n = value.as_f64()?;
    (n.is_finite() && n.fract() == 0.0 && (0.0..=MAX_SAFE_INTEGER).contains(&n)).then_some(n as u64)
}

/// `parseSubagentContextUsage`.
pub fn parse_subagent_context_usage(value: &Value) -> Option<SubagentContextUsageV1> {
    let obj = value.as_object()?;
    let tokens = non_negative_integer(obj.get("tokens")?)?;
    let window = non_negative_integer(obj.get("window")?)?;
    (window >= 1).then_some(SubagentContextUsageV1 { tokens, window })
}

/// `parseSubagentContextUsageNotification`.
pub fn parse_subagent_context_usage_notification(value: &Value) -> Option<SubagentContextUsageNotification> {
    let obj = value.as_object()?;
    let stream_id = obj.get("streamId")?.as_str().filter(|s| !s.is_empty())?;
    let chat_id = obj.get("chatId")?.as_str().filter(|s| !s.is_empty())?;
    let run_id = obj.get("runId")?.as_str().filter(|s| is_safe_subagent_identifier(s))?;
    let usage = parse_subagent_context_usage(obj.get("usage")?)?;
    Some(SubagentContextUsageNotification {
        stream_id: stream_id.to_owned(),
        chat_id: chat_id.to_owned(),
        run_id: run_id.to_owned(),
        usage,
    })
}

/// `subagentContextPercent`: whole-number share of the window (composer meter rounding).
pub fn subagent_context_percent(usage: SubagentContextUsageV1) -> u64 {
    let share = aiden_json::js_round(usage.tokens as f64 / usage.window as f64 * 100.0);
    share.max(0.0) as u64
}

/// `subagentContextIsApproachingLimit`.
pub fn subagent_context_is_approaching_limit(usage: SubagentContextUsageV1) -> bool {
    subagent_context_percent(usage) >= 80
}

/// `SubagentContextUsageLabels`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentContextUsageLabels {
    pub percent: String,
    pub amount: String,
    pub spoken: String,
}

/// `subagentContextUsageLabels`.
pub fn subagent_context_usage_labels(usage: SubagentContextUsageV1) -> SubagentContextUsageLabels {
    use aiden_composer_core::context_pressure::format_context_token_count;
    let percent = subagent_context_percent(usage);
    let used = format_context_token_count(usage.tokens as f64);
    let limit = format_context_token_count(usage.window as f64);
    SubagentContextUsageLabels {
        percent: format!("{percent}%"),
        amount: format!("{used} / {limit} tokens"),
        spoken: format!("context {percent} percent, {used} of {limit} tokens"),
    }
}

/// `SubagentContextUsageByRunId`: shared, reference-stable readings for one chat.
pub type SubagentContextUsageByRunId = Arc<IndexMap<String, SubagentContextUsageV1>>;

const DEFAULT_MAX_CHATS: usize = 32;
const DEFAULT_MAX_RUNS_PER_CHAT: usize = 64;

/// `createSubagentContextUsageStore`: renderer memory of the latest live reading per child run.
#[derive(Debug, Clone)]
pub struct SubagentContextUsageStore {
    max_chats: usize,
    max_runs_per_chat: usize,
    by_chat: IndexMap<String, SubagentContextUsageByRunId>,
    empty: SubagentContextUsageByRunId,
    listeners: IndexMap<u64, ()>,
    next_listener: u64,
    notifications: u64,
}

impl Default for SubagentContextUsageStore {
    fn default() -> Self {
        Self::new(None, None)
    }
}

impl SubagentContextUsageStore {
    pub fn new(max_chats: Option<usize>, max_runs_per_chat: Option<usize>) -> Self {
        Self {
            max_chats: max_chats.unwrap_or(DEFAULT_MAX_CHATS),
            max_runs_per_chat: max_runs_per_chat.unwrap_or(DEFAULT_MAX_RUNS_PER_CHAT),
            by_chat: IndexMap::new(),
            empty: Arc::new(IndexMap::new()),
            listeners: IndexMap::new(),
            next_listener: 0,
            notifications: 0,
        }
    }

    /// Apply one `chat:subagent-context` payload. Malformed payloads and unchanged readings are
    /// ignored (returns false); a change notifies every subscriber once.
    pub fn apply(&mut self, payload: &Value) -> bool {
        let Some(n) = parse_subagent_context_usage_notification(payload) else { return false };
        let current = self.by_chat.get(&n.chat_id).cloned();
        if current.as_ref().and_then(|c| c.get(&n.run_id)) == Some(&n.usage) {
            return false;
        }
        let mut next: IndexMap<String, SubagentContextUsageV1> = current.map(|c| (*c).clone()).unwrap_or_default();
        next.shift_remove(&n.run_id);
        next.insert(n.run_id.clone(), n.usage);
        while next.len() > self.max_runs_per_chat {
            next.shift_remove_index(0);
        }
        self.by_chat.shift_remove(&n.chat_id);
        self.by_chat.insert(n.chat_id, Arc::new(next));
        while self.by_chat.len() > self.max_chats {
            self.by_chat.shift_remove_index(0);
        }
        self.notifications += self.listeners.len() as u64;
        true
    }

    /// Stable (reference-equal until changed) readings for one chat.
    pub fn for_chat(&self, chat_id: Option<&str>) -> SubagentContextUsageByRunId {
        chat_id
            .filter(|id| !id.is_empty())
            .and_then(|id| self.by_chat.get(id).cloned())
            .unwrap_or_else(|| Arc::clone(&self.empty))
    }

    /// Registers a subscriber; returns its id for [`Self::unsubscribe`].
    pub fn subscribe(&mut self) -> u64 {
        self.next_listener += 1;
        self.listeners.insert(self.next_listener, ());
        self.next_listener
    }

    pub fn unsubscribe(&mut self, id: u64) {
        self.listeners.shift_remove(&id);
    }

    /// Total subscriber notifications delivered so far (one per subscriber per change).
    pub fn notifications(&self) -> u64 {
        self.notifications
    }
}

/// `activeSubagentContextUsage`: keep readings only for runs whose view is still active.
pub fn active_subagent_context_usage(
    runs: &[(&str, SubagentViewState)],
    readings: &SubagentContextUsageByRunId,
) -> IndexMap<String, SubagentContextUsageV1> {
    let mut active = IndexMap::new();
    if readings.is_empty() {
        return active;
    }
    for (run_id, state) in runs {
        if !state.is_active() {
            continue;
        }
        if let Some(usage) = readings.get(*run_id) {
            active.insert((*run_id).to_owned(), *usage);
        }
    }
    active
}
