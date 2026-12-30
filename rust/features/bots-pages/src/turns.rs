//! Shared Bot transcript turn walker (`renderer/main/bots/bot-turns.ts`).
//!
//! One reading of a Bot transcript as turns, shared by the chat's rows and the
//! side panel's Activity log, so the two never disagree on when a reply was
//! stopped, cut short by a restart, or carried on.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::activity_steps::{BotRecapStep, BotToolResultStatus, BotTranscriptToolCall, bot_step_from_call};

/// Bot-to-Bot message kind (`"request" | "reply"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotMessageKind {
    Request,
    Reply,
}

/// Outcome for a Bot-to-Bot status entry (`BotMessageStatusOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotMessageStatusOutcome {
    WaitingApproval,
    Silent,
    Expired,
    GaveUp,
    Failed,
    RepliedWhilePaused,
}

/// Payload for a `bot_message_status` transcript entry (`BotMessageStatusEntryData`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotMessageStatusEntryData {
    pub delivery_id: String,
    pub bot_id: String,
    pub bot_name: String,
    pub outcome: BotMessageStatusOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// Row label for a Bot message (`botMessageRowLabel`).
pub fn bot_message_row_label(kind: BotMessageKind, name: &str) -> String {
    match kind {
        BotMessageKind::Request => format!("{name} asked"),
        BotMessageKind::Reply => format!("{name} replied"),
    }
}

/// Status line for a Bot message status entry (`botMessageStatusLine`).
pub fn bot_message_status_line(data: &BotMessageStatusEntryData) -> String {
    let bot = &data.bot_name;
    let summary = data.summary.as_deref().unwrap_or("this action");
    match data.outcome {
        BotMessageStatusOutcome::WaitingApproval => format!("{bot} is waiting for you to approve: {summary}"),
        BotMessageStatusOutcome::Silent => format!("{bot} had nothing to add."),
        BotMessageStatusOutcome::Expired => format!("{bot} didn't answer within 30 minutes."),
        BotMessageStatusOutcome::GaveUp => format!("{bot} gave up: nobody approved {summary}."),
        BotMessageStatusOutcome::Failed => format!("{bot} couldn't answer."),
        BotMessageStatusOutcome::RepliedWhilePaused => format!("{bot} replied"),
    }
}

/// Hand-off kind (`"action" | "sign_in"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotHandoffKind {
    Action,
    SignIn,
}

/// Hand-off outcome (`"done" | "skipped"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotHandoffOutcome {
    Done,
    Skipped,
}

/// What the transcript says the person did (`botHandoffResultLine`).
pub fn bot_handoff_result_line(
    kind: BotHandoffKind,
    outcome: BotHandoffOutcome,
    action: &str,
    origin: Option<&str>,
) -> String {
    if outcome == BotHandoffOutcome::Skipped {
        return format!("You skipped this: {action}");
    }
    if kind == BotHandoffKind::SignIn {
        let host = origin
            .and_then(|o| o.strip_prefix("https://").or_else(|| o.strip_prefix("http://")))
            .map(|rest| rest.split('/').next().unwrap_or(rest))
            .filter(|h| !h.is_empty())
            .unwrap_or_else(|| action.strip_prefix("Sign in to ").unwrap_or(action));
        return format!("You signed in to {host}");
    }
    format!("You did this: {action}")
}

/// Peer exchange direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotPeerDirection {
    Sent,
    Received,
}

/// Peer exchange message kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotPeerMessageKind {
    Request,
    Question,
    Status,
    Fyi,
    Result,
}

/// File operation recorded in the transcript.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotFileOperation {
    Written,
    Edited,
}

/// Notice kind recorded in the transcript.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotNoticeKind {
    Interrupted,
    SessionReset,
}

/// A connector the Bot worked without, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotLeftOutConnector {
    pub name: String,
    pub reason: String,
}

/// Routines skipped while paused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotSkippedRoutineEntry {
    pub routine_id: String,
    pub name: String,
    pub count: usize,
}

/// What a routine did in its own conversation (`routine_report`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRoutineReportEntry {
    pub routine_id: String,
    pub routine_name: String,
    pub run_id: String,
    pub text: String,
    /// `text` is only the start of it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
    /// Tools whose failure the answer does not mention.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unverified_tools: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<i64>,
}

impl BotRoutineReportEntry {
    /// The report a paired computer sent as a message: its label is the routine's name, and the words say
    /// what phones have no other place for.
    pub fn from_message(label: &str, text: &str, at: Option<i64>) -> Self {
        let text = text.strip_prefix(label).and_then(|rest| rest.strip_prefix(": ")).unwrap_or(text);
        let claim = text.rsplit_once("\n\nUnverified claim: ");
        let claim = claim.and_then(|(text, rest)| Some((text, rest.strip_suffix(" failed during this run.")?)));
        let (text, tools) = claim.unwrap_or((text, ""));
        Self {
            routine_id: String::new(),
            routine_name: label.to_owned(),
            run_id: String::new(),
            text: text.to_owned(),
            truncated: false,
            unverified_tools: tools.split(", ").filter(|tool| !tool.is_empty()).map(str::to_owned).collect(),
            at,
        }
    }

    /// The warning that the answer does not say which tools failed.
    pub fn unverified_claim(&self) -> Option<String> {
        let tools = &self.unverified_tools;
        (!tools.is_empty()).then(|| format!("Unverified claim: {} failed during this run.", tools.join(", ")))
    }
}

/// A durable Bot transcript entry (`BotTranscriptEntry`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BotTranscriptEntry {
    User {
        id: String,
        text: String,
        #[serde(rename = "imageCount", default)]
        image_count: usize,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<i64>,
    },
    QuestionAnswer {
        id: String,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<i64>,
    },
    HandoffResult {
        id: String,
        kind: BotHandoffKind,
        outcome: BotHandoffOutcome,
        action: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        origin: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<i64>,
    },
    BotMessage {
        id: String,
        kind: BotMessageKind,
        #[serde(rename = "botId")]
        bot_id: String,
        #[serde(rename = "botName")]
        bot_name: String,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<i64>,
    },
    BotMessageStatus {
        id: String,
        data: BotMessageStatusEntryData,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<i64>,
    },
    Routine {
        id: String,
        label: String,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<i64>,
    },
    Peer {
        id: String,
        #[serde(rename = "exchangeId")]
        exchange_id: String,
        direction: BotPeerDirection,
        #[serde(rename = "peerBotId")]
        peer_bot_id: String,
        #[serde(rename = "peerName")]
        peer_name: String,
        #[serde(rename = "messageKind")]
        message_kind: BotPeerMessageKind,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<i64>,
    },
    Assistant {
        id: String,
        text: String,
        #[serde(rename = "toolCalls", default)]
        tool_calls: Vec<BotTranscriptToolCall>,
        #[serde(rename = "stopReason", default)]
        stop_reason: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<i64>,
    },
    ToolResult {
        id: String,
        #[serde(rename = "toolCallId")]
        tool_call_id: String,
        #[serde(rename = "toolName")]
        tool_name: String,
        #[serde(rename = "isError", default)]
        is_error: bool,
        status: BotToolResultStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<i64>,
    },
    File {
        id: String,
        path: String,
        operation: BotFileOperation,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<i64>,
    },
    SharedImage {
        id: String,
        name: String,
        #[serde(rename = "mimeType")]
        mime_type: String,
        size: usize,
        data: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<i64>,
    },
    Notice {
        id: String,
        notice: BotNoticeKind,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<i64>,
    },
    ConnectCard {
        id: String,
        card: serde_json::Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<i64>,
    },
    FailedTurn {
        id: String,
        #[serde(rename = "retryText")]
        retry_text: Option<String>,
        #[serde(rename = "errorMessage", default, skip_serializing_if = "Option::is_none")]
        error_message: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<i64>,
    },
    MemoryUpdate {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<i64>,
    },
    RoutineProposal {
        id: String,
        proposal: serde_json::Value,
        status: String,
        #[serde(rename = "routineId", default, skip_serializing_if = "Option::is_none")]
        routine_id: Option<String>,
        #[serde(rename = "supersededBy", default, skip_serializing_if = "Option::is_none")]
        superseded_by: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<i64>,
    },
    SettingsChange {
        id: String,
        change: serde_json::Value,
        status: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<i64>,
    },
    SkillProposal {
        id: String,
        proposal: serde_json::Value,
        status: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<i64>,
    },
    LessonProposal {
        id: String,
        lesson: serde_json::Value,
        status: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<i64>,
    },
    LessonLearned {
        id: String,
        lesson: serde_json::Value,
        status: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<i64>,
    },
    MemoryTidy {
        id: String,
        #[serde(rename = "changeId", default, skip_serializing_if = "Option::is_none")]
        change_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<i64>,
    },
    WakeUp {
        id: String,
        #[serde(rename = "wakeUpId")]
        wake_up_id: String,
        #[serde(rename = "fireAt")]
        fire_at: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<i64>,
    },
    RoutinesSkipped {
        id: String,
        since: i64,
        routines: Vec<BotSkippedRoutineEntry>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<i64>,
    },
    /// Connectors the Bot may use that this turn worked without.
    ConnectorsLeftOut {
        id: String,
        connectors: Vec<BotLeftOutConnector>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<i64>,
    },
    RoutineReport {
        id: String,
        #[serde(flatten)]
        report: BotRoutineReportEntry,
    },
    Issue {
        id: String,
        #[serde(default)]
        issue: serde_json::Value,
        #[serde(default = "default_issue_status")]
        status: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<i64>,
    },
}

fn default_issue_status() -> String {
    "open".to_owned()
}

impl BotTranscriptEntry {
    pub fn id(&self) -> &str {
        match self {
            Self::User { id, .. }
            | Self::QuestionAnswer { id, .. }
            | Self::HandoffResult { id, .. }
            | Self::BotMessage { id, .. }
            | Self::BotMessageStatus { id, .. }
            | Self::Routine { id, .. }
            | Self::Peer { id, .. }
            | Self::Assistant { id, .. }
            | Self::ToolResult { id, .. }
            | Self::File { id, .. }
            | Self::SharedImage { id, .. }
            | Self::Notice { id, .. }
            | Self::ConnectCard { id, .. }
            | Self::FailedTurn { id, .. }
            | Self::MemoryUpdate { id, .. }
            | Self::RoutineProposal { id, .. }
            | Self::SettingsChange { id, .. }
            | Self::SkillProposal { id, .. }
            | Self::LessonProposal { id, .. }
            | Self::LessonLearned { id, .. }
            | Self::MemoryTidy { id, .. }
            | Self::WakeUp { id, .. }
            | Self::RoutinesSkipped { id, .. }
            | Self::ConnectorsLeftOut { id, .. }
            | Self::RoutineReport { id, .. }
            | Self::Issue { id, .. } => id,
        }
    }

    pub fn at(&self) -> Option<i64> {
        match self {
            Self::User { at, .. }
            | Self::QuestionAnswer { at, .. }
            | Self::HandoffResult { at, .. }
            | Self::BotMessage { at, .. }
            | Self::BotMessageStatus { at, .. }
            | Self::Routine { at, .. }
            | Self::Peer { at, .. }
            | Self::Assistant { at, .. }
            | Self::ToolResult { at, .. }
            | Self::File { at, .. }
            | Self::SharedImage { at, .. }
            | Self::Notice { at, .. }
            | Self::ConnectCard { at, .. }
            | Self::FailedTurn { at, .. }
            | Self::MemoryUpdate { at, .. }
            | Self::RoutineProposal { at, .. }
            | Self::SettingsChange { at, .. }
            | Self::SkillProposal { at, .. }
            | Self::LessonProposal { at, .. }
            | Self::LessonLearned { at, .. }
            | Self::MemoryTidy { at, .. }
            | Self::WakeUp { at, .. }
            | Self::RoutinesSkipped { at, .. }
            | Self::ConnectorsLeftOut { at, .. }
            | Self::Issue { at, .. } => *at,
            Self::RoutineReport { report, .. } => report.at,
        }
    }
}

/// Summary of what started a turn (`BotTurn["start"]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotTurnStart {
    User { id: String, text: String, image_count: usize },
    QuestionAnswer { id: String, text: String },
    HandoffResult { id: String },
    BotMessage { id: String, kind: BotMessageKind, bot_name: String },
    Routine { id: String, label: String },
    Assistant { id: String },
}

impl BotTurnStart {
    pub fn id(&self) -> &str {
        match self {
            Self::User { id, .. }
            | Self::QuestionAnswer { id, .. }
            | Self::HandoffResult { id }
            | Self::BotMessage { id, .. }
            | Self::Routine { id, .. }
            | Self::Assistant { id } => id,
        }
    }
}

/// One turn in a Bot transcript (`BotTurn`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotTurn {
    pub seq: usize,
    pub start: BotTurnStart,
    pub start_at: Option<i64>,
    pub last_at: Option<i64>,
    pub steps: Vec<BotRecapStep>,
    pub stopped: bool,
    pub interrupted: bool,
}

fn turn_start_of(entry: &BotTranscriptEntry) -> Option<BotTurnStart> {
    match entry {
        BotTranscriptEntry::User { id, text, image_count, .. } => {
            Some(BotTurnStart::User { id: id.clone(), text: text.clone(), image_count: *image_count })
        }
        BotTranscriptEntry::QuestionAnswer { id, text, .. } => {
            Some(BotTurnStart::QuestionAnswer { id: id.clone(), text: text.clone() })
        }
        BotTranscriptEntry::HandoffResult { id, .. } => Some(BotTurnStart::HandoffResult { id: id.clone() }),
        BotTranscriptEntry::BotMessage { id, kind, bot_name, .. } => {
            Some(BotTurnStart::BotMessage { id: id.clone(), kind: *kind, bot_name: bot_name.clone() })
        }
        BotTranscriptEntry::Routine { id, label, .. } => {
            Some(BotTurnStart::Routine { id: id.clone(), label: label.clone() })
        }
        _ => None,
    }
}

/// Visitor for [`walk_bot_turns`].
pub trait BotTurnVisitor {
    fn on_end(&mut self, turn: BotTurn, live: bool);
    fn on_entry(&mut self, _entry: &BotTranscriptEntry, _turn: Option<&BotTurn>) {}
}

/// Walks `entries` as turns; the turn still open at the end is live when `running` (`walkBotTurns`).
pub fn walk_bot_turns<V: BotTurnVisitor>(entries: &[BotTranscriptEntry], running: bool, visitor: &mut V) {
    let mut current: Option<BotTurn> = None;
    let mut by_call: HashMap<String, usize> = HashMap::new();
    let mut next_seq: usize = 0;

    let begin = |current: &mut Option<BotTurn>,
                 by_call: &mut HashMap<String, usize>,
                 next_seq: &mut usize,
                 visitor: &mut V,
                 start: BotTurnStart,
                 at: Option<i64>| {
        if let Some(prev) = current.take() {
            visitor.on_end(prev, false);
        }
        by_call.clear();
        let seq = *next_seq;
        *next_seq += 1;
        *current = Some(BotTurn {
            seq,
            start,
            start_at: at,
            last_at: at,
            steps: Vec::new(),
            stopped: false,
            interrupted: false,
        });
    };

    let carried_on = |turn: &mut BotTurn| {
        if turn.stopped {
            turn.stopped = false;
            turn.interrupted = true;
        }
    };

    for entry in entries {
        if let Some(start) = turn_start_of(entry) {
            begin(&mut current, &mut by_call, &mut next_seq, visitor, start, entry.at());
        }
        match entry {
            BotTranscriptEntry::Assistant { id, tool_calls, stop_reason, at, .. } => {
                if current.is_none() {
                    begin(
                        &mut current,
                        &mut by_call,
                        &mut next_seq,
                        visitor,
                        BotTurnStart::Assistant { id: id.clone() },
                        *at,
                    );
                }
                if let Some(turn) = current.as_mut() {
                    if let Some(ts) = at {
                        turn.last_at = Some(*ts);
                    }
                    for call in tool_calls {
                        let idx = turn.steps.len();
                        turn.steps.push(bot_step_from_call(call));
                        by_call.insert(call.id.clone(), idx);
                    }
                    if stop_reason.as_deref() == Some("aborted") {
                        turn.stopped = true;
                    } else {
                        carried_on(turn);
                    }
                }
            }
            BotTranscriptEntry::ToolResult { tool_call_id, status, at, .. } => {
                if let Some(turn) = current.as_mut() {
                    if let Some(ts) = at {
                        turn.last_at = Some(*ts);
                    }
                    if let Some(&idx) = by_call.get(tool_call_id)
                        && let Some(step) = turn.steps.get_mut(idx)
                    {
                        step.status = (*status).into();
                    }
                    if *status == BotToolResultStatus::Stopped {
                        turn.stopped = true;
                    }
                }
            }
            BotTranscriptEntry::Notice { notice, .. } => {
                if let Some(mut turn) = current.take() {
                    if *notice == BotNoticeKind::Interrupted {
                        turn.stopped = false;
                        turn.interrupted = true;
                    }
                    visitor.on_end(turn, false);
                }
                by_call.clear();
            }
            BotTranscriptEntry::FailedTurn { .. } => {
                if let Some(turn) = current.as_mut() {
                    carried_on(turn);
                }
            }
            _ => {}
        }
        visitor.on_entry(entry, current.as_ref());
    }
    if let Some(last) = current.take() {
        visitor.on_end(last, running);
    }
}
