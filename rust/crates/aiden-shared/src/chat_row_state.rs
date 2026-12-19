//! `renderer/shared/chat-row-state.ts`: sidebar row state, unread markers and failed turns.

use aiden_json::{Object, Value};

use crate::js::is_safe_integer;
use crate::provider_failure::parse_provider_failure_v1;

/// `ChatRowState`, in display priority order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChatRowState {
    /// A tool approval waits on the person.
    NeedsApproval,
    /// A question waits on the person.
    NeedsInput,
    /// A generation runs.
    Working,
    /// Nothing happens.
    Idle,
}

/// `CHAT_ROW_STATES`.
pub const CHAT_ROW_STATES: [ChatRowState; 4] =
    [ChatRowState::NeedsApproval, ChatRowState::NeedsInput, ChatRowState::Working, ChatRowState::Idle];

impl ChatRowState {
    /// Wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NeedsApproval => "needs_approval",
            Self::NeedsInput => "needs_input",
            Self::Working => "working",
            Self::Idle => "idle",
        }
    }

    /// `CHAT_ROW_STATE_LABELS`.
    pub fn label(self) -> &'static str {
        match self {
            Self::NeedsApproval => "Needs approval",
            Self::NeedsInput => "Needs input",
            Self::Working => "Working",
            Self::Idle => "Idle",
        }
    }

    /// Parse a wire name.
    pub fn parse(value: &str) -> Option<Self> {
        CHAT_ROW_STATES.into_iter().find(|state| state.as_str() == value)
    }
}

/// `ChatRowStateSignals`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ChatRowStateSignals {
    /// A generation runs (or reconciles).
    pub active: bool,
    /// A tool approval prompt waits.
    pub needs_approval: bool,
    /// An ask-user question waits.
    pub needs_input: bool,
}

/// `chatRowState`: a blocking prompt outranks work, even when the activity signal lags.
pub fn chat_row_state(signals: ChatRowStateSignals) -> ChatRowState {
    if signals.needs_approval {
        ChatRowState::NeedsApproval
    } else if signals.needs_input {
        ChatRowState::NeedsInput
    } else if signals.active {
        ChatRowState::Working
    } else {
        ChatRowState::Idle
    }
}

/// `isChatRowState`.
pub fn is_chat_row_state(value: &Value) -> bool {
    value.as_str().is_some_and(|s| ChatRowState::parse(s).is_some())
}

/// `CHAT_ROW_FAILED_LABEL`.
pub const CHAT_ROW_FAILED_LABEL: &str = "Failed";

/// `isFailedAssistantTurn`: an assistant message with a valid provider failure or a failed
/// timeline. A Stop is a cancellation and never counts.
pub fn is_failed_assistant_turn(role: &str, provider_failure: Option<&Value>, timeline_status: Option<&str>) -> bool {
    role == "assistant" && (parse_provider_failure_v1(provider_failure).is_some() || timeline_status == Some("failed"))
}

/// `ChatReadMarkersSnapshot`.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatReadMarkersSnapshot {
    /// Store revision.
    pub revision: f64,
    /// When read tracking began on this installation.
    pub baseline_at: f64,
    /// Chat id to createdAt of the newest message viewed, in key order.
    pub read_through: Vec<(String, f64)>,
    /// Chat id to message position, for same-millisecond ties.
    pub read_through_sequence: Option<Vec<(String, f64)>>,
}

impl ChatReadMarkersSnapshot {
    /// `readThrough[chatId]`.
    pub fn read_through(&self, chat_id: &str) -> Option<f64> {
        self.read_through.iter().find(|(id, _)| id == chat_id).map(|(_, at)| *at)
    }

    /// `readThroughSequence?.[chatId]`.
    pub fn read_through_sequence(&self, chat_id: &str) -> Option<f64> {
        self.read_through_sequence.as_ref()?.iter().find(|(id, _)| id == chat_id).map(|(_, at)| *at)
    }

    /// The JSON shape `parseChatReadMarkersSnapshot` returns.
    pub fn to_value(&self) -> Value {
        let pairs = |pairs: &[(String, f64)]| {
            Value::Object(pairs.iter().map(|(k, v)| (k.clone(), Value::Number(*v))).collect::<Object>())
        };
        let mut out = Object::new();
        out.insert("revision", Value::Number(self.revision));
        out.insert("baselineAt", Value::Number(self.baseline_at));
        out.insert("readThrough", pairs(&self.read_through));
        if let Some(sequence) = &self.read_through_sequence {
            out.insert("readThroughSequence", pairs(sequence));
        }
        Value::Object(out)
    }
}

/// `applyChatReadMarkersSnapshot`: ignores a late snapshot, so an initial read can't undo a newer
/// change.
#[must_use]
pub fn apply_chat_read_markers_snapshot(
    current: Option<ChatReadMarkersSnapshot>,
    snapshot: ChatReadMarkersSnapshot,
) -> ChatReadMarkersSnapshot {
    match current {
        Some(current) if snapshot.revision < current.revision => current,
        _ => snapshot,
    }
}

/// `MAX_CHAT_READ_MARKERS`.
pub const MAX_CHAT_READ_MARKERS: usize = 10_000;

fn is_timestamp(value: Option<&Value>) -> Option<f64> {
    value.and_then(Value::as_f64).filter(|n| is_safe_integer(*n) && *n >= 0.0)
}

/// `/^[A-Za-z0-9._:-]{1,160}$/u`.
fn is_safe_chat_id(id: &str) -> bool {
    (1..=160).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b".:_-".contains(&b))
}

/// `parseChatReadMarkersSnapshot`.
pub fn parse_chat_read_markers_snapshot(value: &Value) -> Option<ChatReadMarkersSnapshot> {
    let record = value.as_object()?;
    let revision = is_timestamp(record.get("revision"))?;
    let baseline_at = is_timestamp(record.get("baselineAt"))?;
    let raw = record.get("readThrough")?.as_object()?;
    let mut read_through = Vec::new();
    for (chat_id, at) in raw {
        if !is_safe_chat_id(chat_id) {
            return None;
        }
        let at = is_timestamp(Some(at))?;
        if read_through.len() + 1 > MAX_CHAT_READ_MARKERS {
            return None;
        }
        read_through.push((chat_id.clone(), at));
    }
    let read_through_sequence = match record.get("readThroughSequence") {
        None => None,
        Some(raw) => {
            let raw = raw.as_object()?;
            let mut sequence = Vec::new();
            for (id, at) in raw {
                if !raw_has(&read_through, id) {
                    return None;
                }
                sequence.push((id.clone(), is_timestamp(Some(at))?));
            }
            Some(sequence)
        }
    };
    Some(ChatReadMarkersSnapshot { revision, baseline_at, read_through, read_through_sequence })
}

fn raw_has(pairs: &[(String, f64)], id: &str) -> bool {
    pairs.iter().any(|(k, _)| k == id)
}

/// `isChatUnread`: only assistant output persisted after the last view (and after the baseline)
/// is unread; a chat with no recorded assistant time never is.
pub fn is_chat_unread(
    last_assistant_at: Option<f64>,
    markers: Option<&ChatReadMarkersSnapshot>,
    chat_id: &str,
    last_assistant_sequence: Option<f64>,
) -> bool {
    let Some(markers) = markers else { return false };
    let Some(last) = last_assistant_at.filter(|n| is_safe_integer(*n) && *n >= 0.0) else { return false };
    let viewed = markers.baseline_at.max(markers.read_through(chat_id).unwrap_or(0.0));
    if last != viewed {
        return last > viewed;
    }
    let valid = |n: Option<f64>| n.filter(|n| is_safe_integer(*n) && *n >= 0.0);
    match (valid(last_assistant_sequence), valid(markers.read_through_sequence(chat_id))) {
        (Some(last), Some(seen)) => last > seen,
        _ => false,
    }
}
