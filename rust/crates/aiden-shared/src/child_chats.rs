//! Chats that run other chats (`renderer/shared/child-chats.ts`).
//!
//! Shared by the agent orchestration layer (the `child_chats` tool and its approvals),
//! Settings → Approvals → Advanced ("Chats can start other chats"), and the composer/transcript UI.

use aiden_json::Value;
use serde::{Deserialize, Serialize};

pub const CHILD_CHATS_TOOL_NAME: &str = "child_chats";
/// Offered in a started chat whose lead asked for a structured result.
pub const SUBMIT_RESULT_TOOL_NAME: &str = "submit_result";

pub const CHILD_CHATS_ACTIONS: [&str; 6] = ["start", "send", "wait", "read", "list", "stop"];
pub const CHILD_CHATS_SEND_MODES: [&str; 3] = ["auto", "queue", "steer"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChildChatsAction {
    Start,
    Send,
    Wait,
    Read,
    List,
    Stop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChildChatsSendMode {
    Auto,
    Queue,
    Steer,
}

impl ChildChatsSendMode {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "auto" => Some(Self::Auto),
            "queue" => Some(Self::Queue),
            "steer" => Some(Self::Steer),
            _ => None,
        }
    }
}

/// Limits matching `CHILD_CHATS_LIMITS` in `renderer/shared/child-chats.ts`.
pub mod limits {
    /// Chats one `wait` follows.
    pub const WAIT_CHATS: usize = 8;
    /// The longest one `wait` holds; a timeout never stops a chat.
    pub const WAIT_MAX_SECONDS: u64 = 600;
    pub const WAIT_DEFAULT_SECONDS: u64 = 120;
    /// Messages one `read` returns, each cut to `MESSAGE_CHARS`.
    pub const READ_MESSAGES: usize = 20;
    pub const READ_DEFAULT_MESSAGES: usize = 6;
    pub const MESSAGE_CHARS: usize = 20_000;
    pub const TITLE_CHARS: usize = 200;
    pub const TASK_CHARS: usize = 100_000;
    /// Chats one `start` call names; a guard on one call, not on how many run.
    pub const START_CHATS: usize = 20;
}

/// "Chats can start other chats": on unless the person turned it off.
pub fn child_chats_enabled(child_chats: Option<bool>) -> bool {
    child_chats != Some(false)
}

/// Starting a chat is Consequential (judged in Auto, asked in Ask); sending,
/// waiting, reading, listing and stopping the lead's own chats are Exempt.
pub fn child_chats_requires_approval(tool_name: &str, args: Option<&Value>) -> bool {
    if tool_name != CHILD_CHATS_TOOL_NAME {
        return false;
    }
    args.and_then(Value::as_object).and_then(|obj| obj.get("action")).and_then(Value::as_str) == Some("start")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartedChatState {
    Idle,
    Running,
    WaitingForInput,
    WaitingForApproval,
    Done,
    Failed,
}

impl StartedChatState {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "idle" => Some(Self::Idle),
            "running" => Some(Self::Running),
            "waiting_for_input" => Some(Self::WaitingForInput),
            "waiting_for_approval" => Some(Self::WaitingForApproval),
            "done" => Some(Self::Done),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Running => "running",
            Self::WaitingForInput => "waiting_for_input",
            Self::WaitingForApproval => "waiting_for_approval",
            Self::Done => "done",
            Self::Failed => "failed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartedChatOutcome {
    Completed,
    Stopped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartedChatReason {
    Interrupted,
    Error,
}

/// One started chat as the desktop's chip shows it (`chats:childChats`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartedChatView {
    pub chat_id: String,
    pub title: String,
    pub state: StartedChatState,
    #[serde(default, skip_serializing_if = "is_false")]
    pub took_over: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<StartedChatOutcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<StartedChatReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// The list main sent, with damaged rows dropped.
pub fn parse_started_chat_views(value: &Value) -> Vec<StartedChatView> {
    let Some(entries) = value.as_array() else {
        return Vec::new();
    };
    let mut views = Vec::new();
    for entry in entries {
        let Some(row) = entry.as_object() else { continue };
        let Some(chat_id) = row.get("chatId").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
            continue;
        };
        let Some(title) = row.get("title").and_then(Value::as_str) else {
            continue;
        };
        let Some(state) = row.get("state").and_then(Value::as_str).and_then(StartedChatState::parse) else {
            continue;
        };
        let took_over = row.get("tookOver") == Some(&Value::Bool(true));
        let outcome = match row.get("outcome").and_then(Value::as_str) {
            Some("completed") => Some(StartedChatOutcome::Completed),
            Some("stopped") => Some(StartedChatOutcome::Stopped),
            _ => None,
        };
        let reason = match row.get("reason").and_then(Value::as_str) {
            Some("interrupted") => Some(StartedChatReason::Interrupted),
            Some("error") => Some(StartedChatReason::Error),
            _ => None,
        };
        let branch = row.get("branch").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
        views.push(StartedChatView {
            chat_id: chat_id.to_owned(),
            title: title.to_owned(),
            state,
            took_over,
            outcome,
            reason,
            branch,
        });
    }
    views
}

/// Still going: running, or waiting for the person's approval or answer.
pub fn started_chat_working(view: &StartedChatView) -> bool {
    matches!(
        view.state,
        StartedChatState::Running | StartedChatState::WaitingForInput | StartedChatState::WaitingForApproval
    )
}

/// The chip's label: how many are working, or how many there are once none is.
pub fn started_chats_chip_label(views: &[StartedChatView]) -> String {
    let working = views.iter().filter(|v| started_chat_working(v)).count();
    if working > 0 {
        let noun = if working == 1 { "chat" } else { "chats" };
        return format!("{working} {noun} working");
    }
    let noun = if views.len() == 1 { "chat" } else { "chats" };
    format!("{} started {noun}", views.len())
}

/// One row's status line.
pub fn started_chat_status(view: &StartedChatView) -> String {
    let suffix = match view.branch.as_deref() {
        Some(branch) if !branch.is_empty() => format!(" · {branch}"),
        _ => String::new(),
    };
    if view.took_over {
        return format!("Yours now{suffix}");
    }
    match view.state {
        StartedChatState::Running => format!("Working{suffix}"),
        StartedChatState::WaitingForApproval => format!("Needs your approval{suffix}"),
        StartedChatState::WaitingForInput => format!("Needs your answer{suffix}"),
        StartedChatState::Done => {
            let label = if view.outcome == Some(StartedChatOutcome::Stopped) { "Stopped" } else { "Done" };
            format!("{label}{suffix}")
        }
        StartedChatState::Failed => {
            let label = if view.reason == Some(StartedChatReason::Interrupted) {
                "Interrupted"
            } else {
                "Stopped with an error"
            };
            format!("{label}{suffix}")
        }
        StartedChatState::Idle => format!("Idle{suffix}"),
    }
}
