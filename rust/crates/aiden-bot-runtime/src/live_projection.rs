//! Bot transcript and live session projection (`main/services/bot-runtime/live-projection.ts`).

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use aiden_bots::lessons::{
    BOT_LESSON_LEARNED_ENTRY_KIND, BOT_LESSON_PROPOSAL_ENTRY_KIND, BOT_LESSON_STATUS_ENTRY_KIND,
};
use aiden_bots::memory::types::BOT_MEMORY_REVIEW_ENTRY_KIND;
use aiden_bots::open_work::provenance::words_to_retry;
use aiden_bots::plans::model::{BotPlanStatus, BotPlanView};
use aiden_bots::routine_proposals::{
    BOT_ROUTINE_PROPOSAL_ENTRY_KIND, BOT_ROUTINE_PROPOSAL_STATUS_ENTRY_KIND, BotRoutineProposalEntryData,
    read_stored_card,
};
use aiden_bots::scheduled_routines::{BOT_ROUTINE_SILENT_TOKEN, bot_routine_prompt_of};
use aiden_bots::settings_changes::model::{
    BOT_SETTINGS_CHANGE_ENTRY_KIND, BOT_SETTINGS_CHANGE_STATUS_ENTRY_KIND, BotSettingsChangeEntryData,
    BotSettingsChangeStatus, bot_settings_change_of, bot_settings_change_status_of,
};
use aiden_bots::skills::{
    BOT_SKILL_PROPOSAL_ENTRY_KIND, BOT_SKILL_PROPOSAL_STATUS_ENTRY_KIND, BotSkillProposalCard, bot_skill_proposal_of,
};
use aiden_bots::wake_ups::BOT_WAKE_UP_ENTRY_KIND;
use aiden_shared::bots::handoffs::bot_handoff_result_line;
use aiden_shared::bots::issues::{
    BOT_ISSUE_ENTRY_KIND, BOT_ISSUE_STATUS_ENTRY_KIND, BotIssue, BotIssueResolution, bot_issue_of, bot_issue_status_of,
};
use aiden_shared::bots::messages::BOT_MESSAGE_STATUS_ENTRY_KIND;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

mod turns;

use turns::{
    ProjectedTurn, continue_turn, continues_turn, find_active_turn_boundary, has_same_raw_prefix, silence_turn,
};

use crate::active_transcript_watch::{ActiveConversationView, watch_active_conversation};
use crate::bot_activity::{BotActivityPhase, BotToolPhase};
use crate::bot_activity_detail::bot_step_descriptor;
use crate::bot_input_entry::{
    BOT_MESSAGE_INPUT_KIND, BOT_PEER_INPUT_KIND, BOT_PERSON_INPUT_KIND, BOT_ROUTINE_INPUT_KIND, is_bot_input_entry_kind,
};
use crate::bot_questions::BotQuestionPrompt;
use crate::bot_session_service::{BOT_NOTICE_ENTRY_KIND, BotSessionState};
use crate::contracts::{
    BOT_HANDOFF_RESULT_ENTRY_KIND, BOT_HANDOFF_TOOL_NAME, BOT_SIGN_IN_TOOL_NAME, BotHandoffKind, BotHandoffOutcome,
    BotHandoffResultDetails, BotPendingAccessRequest, BotPendingHandoff, bot_handoff_result_of,
};
use crate::durable_harness::{
    ASSISTANT_ENTRY_KIND, DurableConversation, DurableError, EntryPage, EntryRecord, EntryScanOrder,
    TOOL_RESULT_ENTRY_KIND, USER_ENTRY_KIND, WatchEnd,
};

/// Status of a projected tool result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotToolResultStatus {
    Ok,
    Failed,
    Blocked,
    Stopped,
}

/// Projected tool call stub on an assistant entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotProjectedToolCall {
    pub id: String,
    pub name: String,
}

/// Projected Bot transcript entry (`BotTranscriptEntry`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BotTranscriptEntry {
    User {
        id: String,
        text: String,
        #[serde(default)]
        image_count: usize,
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
    Assistant {
        id: String,
        text: String,
        #[serde(default)]
        tool_calls: Vec<BotProjectedToolCall>,
        stop_reason: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<i64>,
    },
    ToolResult {
        id: String,
        tool_call_id: String,
        tool_name: String,
        is_error: bool,
        status: BotToolResultStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<i64>,
    },
    Notice {
        id: String,
        notice: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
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
        kind: String,
        outcome: String,
        action: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        origin: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<i64>,
    },
    /// Routines that came due while the Bot was paused.
    RoutinesSkipped { id: String, since: i64, routines: Vec<BotSkippedRoutine> },
}

/// One routine a pause skipped, and how often.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotSkippedRoutine {
    pub routine_id: String,
    pub name: String,
    pub count: u64,
}

/// A connector a Bot worked without, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotLeftOutConnector {
    pub name: String,
    pub reason: String,
}

/// The `aiden.bot-notice` payload that says which connectors a turn worked without. The Electron app
/// skips notices it doesn't know.
pub fn connectors_left_out_notice(connectors: &[BotLeftOutConnector]) -> Value {
    json!({ "notice": CONNECTORS_LEFT_OUT_NOTICE, "connectors": connectors })
}

const CONNECTORS_LEFT_OUT_NOTICE: &str = "connectors_left_out";

/// The card or line a `aiden.bot-notice` entry shows, if it shows one.
fn projected_notice(entry: &EntryRecord) -> Option<BotTranscriptEntry> {
    let data = entry.data.as_ref()?;
    let id = entry.id.to_string();
    match data.get("notice")?.as_str()? {
        notice @ ("interrupted" | "session_reset") => {
            Some(BotTranscriptEntry::Notice { id, notice: notice.to_owned(), text: None, at: None })
        }
        "routines_skipped" => {
            let since = data.get("since")?.as_i64()?;
            let routines: Vec<BotSkippedRoutine> = data
                .get("routines")?
                .as_array()?
                .iter()
                .filter_map(|routine| serde_json::from_value(routine.clone()).ok())
                .filter(|routine: &BotSkippedRoutine| routine.count > 0)
                .collect();
            (!routines.is_empty()).then_some(BotTranscriptEntry::RoutinesSkipped { id, since, routines })
        }
        _ => None,
    }
}

fn extract_text_and_images(model: &[Value]) -> (String, usize) {
    let contents = || model.iter().filter_map(|message| message.get("content"));
    (contents().map(text_of_content).collect(), contents().map(image_count_of_content).sum())
}

fn entry_timestamp(entry: &EntryRecord) -> Option<i64> {
    entry
        .model
        .first()
        .and_then(|m| m.get("timestamp"))
        .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)))
        .or(if entry.created_at > 0 { Some(entry.created_at) } else { None })
}

fn tool_result_status(entry: &EntryRecord, is_error: bool) -> BotToolResultStatus {
    if !is_error {
        return BotToolResultStatus::Ok;
    }
    if let Some(diags) = entry.data.as_ref().and_then(|d| d.get("diagnostics")).and_then(Value::as_array) {
        for d in diags {
            if let Some(code) = d.get("code").and_then(Value::as_str) {
                if code == "blocked" || code == "denied" {
                    return BotToolResultStatus::Blocked;
                }
                if code == "stopped" || code == "interrupted" || code == "aborted" {
                    return BotToolResultStatus::Stopped;
                }
            }
        }
    }
    BotToolResultStatus::Failed
}

/// Project committed durable entries into user-visible [`BotTranscriptEntry`] items,
/// collapsing silent routine turns (`[SILENT]`) and hidden inputs.
pub fn project_bot_transcript(entries: &[EntryRecord]) -> Vec<BotTranscriptEntry> {
    // Collect hidden request ids from `aiden.bot-notice` (`notice: "hidden_input"`).
    let mut hidden_requests: HashSet<String> = HashSet::new();
    let mut routine_labels: Vec<(u64, String)> = Vec::new();
    for entry in entries {
        if entry.kind == "aiden.bot-notice"
            && let Some(data) = entry.data.as_ref()
        {
            match data.get("notice").and_then(Value::as_str) {
                Some("hidden_input") => {
                    if let Some(rid) = data.get("requestId").and_then(Value::as_str) {
                        hidden_requests.insert(rid.to_owned());
                    }
                }
                Some("routine") => {
                    let label = data.get("label").and_then(Value::as_str).unwrap_or("Routine").to_owned();
                    routine_labels.push((entry.id, label));
                }
                _ => {}
            }
        }
    }

    // Group entries into turns so silent routine turns (`[SILENT]`) can be suppressed cleanly.
    let mut raw_projected: Vec<(bool, Vec<BotTranscriptEntry>)> = Vec::new();
    let mut current_turn: Vec<BotTranscriptEntry> = Vec::new();
    let mut current_is_routine = false;

    for entry in entries {
        if entry.head.is_some() {
            // Head markers (resets/compactions) start a clean boundary.
            if !current_turn.is_empty() {
                raw_projected.push((current_is_routine, std::mem::take(&mut current_turn)));
            }
            current_is_routine = false;
            continue;
        }
        if entry.kind == "aiden.bot-notice" {
            current_turn.extend(projected_notice(entry));
            continue;
        }
        if continues_turn(entry) {
            continue;
        }
        if is_bot_input_entry_kind(&entry.kind) {
            if !current_turn.is_empty() {
                raw_projected.push((current_is_routine, std::mem::take(&mut current_turn)));
            }
            let req_id = entry.data.as_ref().and_then(|d| d.get("requestId")).and_then(Value::as_str);
            if req_id.is_some_and(|r| hidden_requests.contains(r)) {
                current_is_routine = false;
                continue;
            }
            let (text, image_count) = extract_text_and_images(&entry.model);
            let at = entry_timestamp(entry);
            if entry.kind == BOT_ROUTINE_INPUT_KIND {
                current_is_routine = true;
                let label = routine_labels
                    .iter()
                    .rev()
                    .find(|(id, _)| *id < entry.id)
                    .map(|(_, l)| l.clone())
                    .unwrap_or_else(|| "Routine".to_owned());
                current_turn.push(BotTranscriptEntry::Routine {
                    id: entry.id.to_string(),
                    label,
                    text: bot_routine_prompt_of(&text).to_owned(),
                    at,
                });
            } else if entry.kind == BOT_PERSON_INPUT_KIND
                || entry.kind == USER_ENTRY_KIND
                || entry.kind == BOT_PEER_INPUT_KIND
                || entry.kind == BOT_MESSAGE_INPUT_KIND
            {
                current_is_routine = false;
                current_turn.push(BotTranscriptEntry::User { id: entry.id.to_string(), text, image_count, at });
            }
            continue;
        }
        if entry.kind == ASSISTANT_ENTRY_KIND {
            let Some(msg) = entry.model.first() else {
                continue;
            };
            let (text, _) = extract_text_and_images(&entry.model);
            let stop_reason = msg.get("stopReason").and_then(Value::as_str).unwrap_or("stop").to_owned();
            let tool_calls = msg
                .get("content")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter(|b| b.get("type").and_then(Value::as_str) == Some("toolCall"))
                        .map(|b| BotProjectedToolCall {
                            id: b.get("id").and_then(Value::as_str).unwrap_or("").to_owned(),
                            name: b.get("name").and_then(Value::as_str).unwrap_or("").to_owned(),
                        })
                        .collect()
                })
                .unwrap_or_default();
            current_turn.push(BotTranscriptEntry::Assistant {
                id: entry.id.to_string(),
                text,
                tool_calls,
                stop_reason,
                at: entry_timestamp(entry),
            });
            continue;
        }
        if entry.kind == TOOL_RESULT_ENTRY_KIND {
            let Some(msg) = entry.model.first() else {
                continue;
            };
            let is_error = msg.get("isError").and_then(Value::as_bool).unwrap_or(false);
            let tool_call_id = msg.get("toolCallId").and_then(Value::as_str).unwrap_or("").to_owned();
            let tool_name = msg.get("toolName").and_then(Value::as_str).unwrap_or("").to_owned();
            let details = msg.get("details").or_else(|| entry.data.as_ref().and_then(|data| data.get("details")));
            if tool_name == aiden_composer_core::ask_user_question::ASK_USER_QUESTION_TOOL_NAME
                && !is_error
                && let Some(text) = details
                    .and_then(|details| details.get("answerText"))
                    .and_then(Value::as_str)
                    .filter(|text| !text.trim().is_empty())
            {
                current_turn.push(BotTranscriptEntry::QuestionAnswer {
                    id: entry.id.to_string(),
                    text: text.to_owned(),
                    at: entry_timestamp(entry),
                });
                continue;
            }
            if (tool_name == crate::contracts::BOT_HANDOFF_TOOL_NAME
                || tool_name == crate::contracts::BOT_SIGN_IN_TOOL_NAME)
                && !is_error
                && let Some(result) = details.and_then(crate::contracts::bot_handoff_result_of)
            {
                current_turn.push(BotTranscriptEntry::HandoffResult {
                    id: format!("handoff:{tool_call_id}"),
                    kind: result.kind.as_str().to_owned(),
                    outcome: result.outcome.as_str().to_owned(),
                    action: result.action,
                    note: result.note,
                    origin: result.origin,
                    at: entry_timestamp(entry),
                });
                continue;
            }
            let status = tool_result_status(entry, is_error);
            current_turn.push(BotTranscriptEntry::ToolResult {
                id: entry.id.to_string(),
                tool_call_id,
                tool_name,
                is_error,
                status,
                at: entry_timestamp(entry),
            });
        }
    }
    if !current_turn.is_empty() {
        raw_projected.push((current_is_routine, current_turn));
    }

    let mut out = Vec::new();
    for (is_routine, turn) in raw_projected {
        if is_routine && is_silent_projected_turn(&turn) {
            // Written on unpause, between turns: no turn owns this card, so a silent one never hides it.
            out.extend(turn.into_iter().filter(|entry| matches!(entry, BotTranscriptEntry::RoutinesSkipped { .. })));
            continue;
        }
        out.extend(turn);
    }
    out
}

fn is_silent_projected_turn(turn: &[BotTranscriptEntry]) -> bool {
    let mut saw_assistant = false;
    let mut saw_tool_error = false;
    for entry in turn {
        match entry {
            BotTranscriptEntry::Assistant { text, tool_calls, .. } => {
                if !tool_calls.is_empty() {
                    continue;
                }
                saw_assistant = true;
                if text.trim() != BOT_ROUTINE_SILENT_TOKEN {
                    return false;
                }
            }
            BotTranscriptEntry::ToolResult { is_error: true, .. } => {
                saw_tool_error = true;
            }
            _ => {}
        }
    }
    saw_assistant && !saw_tool_error
}

/// Paginated entry scanner port for [`project_newest_bot_turn_entries`].
pub trait BotEntryPageReader: Send + Sync {
    fn scan_entries(
        &self,
        order: EntryScanOrder,
        limit: usize,
        cursor: Option<u64>,
    ) -> Pin<Box<dyn Future<Output = Result<EntryPage, DurableError>> + Send>>;
}

impl BotEntryPageReader for DurableConversation {
    fn scan_entries(
        &self,
        order: EntryScanOrder,
        limit: usize,
        cursor: Option<u64>,
    ) -> Pin<Box<dyn Future<Output = Result<EntryPage, DurableError>> + Send>> {
        let res = self.entries(order, limit, cursor);
        Box::pin(async move { res })
    }
}

/// Project only the newest non-silent turn by paging descending from the end of the conversation,
/// stopping at a head marker or once a complete visible turn is captured.
pub async fn project_newest_bot_turn_entries(
    reader: &dyn BotEntryPageReader,
    page_size: usize,
) -> Result<Vec<BotTranscriptEntry>, DurableError> {
    let limit = page_size.max(1);
    let mut collected_desc: Vec<EntryRecord> = Vec::new();
    let mut cursor: Option<u64> = None;

    loop {
        let page = reader.scan_entries(EntryScanOrder::Descending, limit, cursor).await?;
        if page.items.is_empty() {
            break;
        }
        let mut hit_head = false;
        for item in page.items {
            let is_head = item.head.is_some();
            collected_desc.push(item);
            if is_head {
                hit_head = true;
                break;
            }
        }
        // Check if we already have at least one visible non-silent turn (an input entry whose
        // projected output is non-empty) OR we hit a head marker.
        if hit_head {
            break;
        }
        let mut asc = collected_desc.clone();
        asc.reverse();
        let projected = project_bot_transcript(&asc);
        let has_visible_input =
            projected.iter().any(|e| matches!(e, BotTranscriptEntry::User { .. } | BotTranscriptEntry::Routine { .. }));
        if has_visible_input {
            // If a routine notice immediately precedes the oldest input, we may already have it;
            // either way, the newest turn's entries after its input are complete.
            return Ok(projected);
        }
        cursor = page.next;
        if cursor.is_none() {
            break;
        }
    }

    collected_desc.reverse();
    Ok(project_bot_transcript(&collected_desc))
}

/// Threshold above which undelivered live events collapse into a fresh snapshot.
pub const BOT_LIVE_COLLAPSE_THRESHOLD: usize = 100;

/// Live activity phase in strict priority order:
/// `Stopping > WaitingCard > Compacting > RunningTool > Resuming > Writing > GettingReady > Idle`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotLivePhase {
    Idle,
    GettingReady,
    Resuming,
    RunningTool { label: String },
    Compacting,
    WaitingCard { kind: String },
    Stopping,
    Writing,
}

/// Inputs used to compute the live activity phase in strict priority order.
#[derive(Debug, Clone, Default)]
pub struct BotLivePhaseInputs {
    pub running: bool,
    pub stopping: bool,
    pub waiting_card: Option<String>,
    pub compacting: bool,
    pub newest_running_tool: Option<String>,
    pub resuming: bool,
    pub streaming_text: bool,
}

/// Compute the live phase in strict order:
/// stop -> waiting card -> compaction -> newest running tool -> resume -> writing -> getting ready.
pub fn compute_bot_live_phase(i: &BotLivePhaseInputs) -> BotLivePhase {
    if !i.running {
        return BotLivePhase::Idle;
    }
    if i.stopping {
        return BotLivePhase::Stopping;
    }
    if let Some(ref kind) = i.waiting_card {
        return BotLivePhase::WaitingCard { kind: kind.clone() };
    }
    if i.compacting {
        return BotLivePhase::Compacting;
    }
    if let Some(ref tool) = i.newest_running_tool {
        return BotLivePhase::RunningTool { label: tool.clone() };
    }
    if i.resuming {
        return BotLivePhase::Resuming;
    }
    if i.streaming_text {
        return BotLivePhase::Writing;
    }
    BotLivePhase::GettingReady
}

/// Summary of a Bot for the sidebar list (`listSummary`), computed without projecting full transcripts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotListSummary {
    pub bot_id: String,
    pub last_reply_at: Option<i64>,
    pub needs_you: bool,
    pub paused: bool,
    pub unavailable: bool,
}

/// Event delivered to a [`BotLiveProjection`] subscriber.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BotLiveEvent {
    Snapshot {
        epoch: u64,
        seq: u64,
        entries: Vec<BotTranscriptEntry>,
        phase: BotLivePhase,
        needs_you: bool,
        paused: bool,
        plan: Option<Value>,
        connect_cards: HashMap<String, String>,
        queued_person_ids: Vec<String>,
    },
    Delta {
        epoch: u64,
        seq: u64,
        entry: BotTranscriptEntry,
    },
    Plan {
        epoch: u64,
        seq: u64,
        plan: Option<Value>,
    },
    ConnectCard {
        epoch: u64,
        seq: u64,
        card_id: String,
        status: String,
    },
    Phase {
        epoch: u64,
        seq: u64,
        phase: BotLivePhase,
    },
    Closed,
}

/// Extract person-facing reply timestamps newest-first, ignoring person messages and replies with no text or no timestamp.
pub fn recent_bot_reply_times(entries: &[BotTranscriptEntry]) -> Vec<i64> {
    let mut times: Vec<i64> = entries
        .iter()
        .filter_map(|e| match e {
            BotTranscriptEntry::Assistant { text, at, .. } if !text.trim().is_empty() => *at,
            _ => None,
        })
        .collect();
    times.reverse();
    times
}

/// Most recent person-facing reply timestamp (`lastReplyAt`), agreeing with [`recent_bot_reply_times`].
pub fn last_bot_reply_time(entries: &[BotTranscriptEntry]) -> Option<i64> {
    recent_bot_reply_times(entries).into_iter().next()
}

/// Filter queued submission descriptors to person-sent ids only (excluding passive writes, routines, and intros).
pub fn filter_queued_person_ids(queued: &[(String, &str, Option<&str>)]) -> Vec<String> {
    queued
        .iter()
        .filter(|(_, sub_type, req_id)| {
            *sub_type == "input"
                && !req_id
                    .is_some_and(|r| r.starts_with("routine:") || r.starts_with("intro:") || r.starts_with("bot:"))
        })
        .map(|(id, _, _)| id.clone())
        .collect()
}

struct BotState {
    epoch: u64,
    seq: u64,
    deleted: bool,
    paused: bool,
    unavailable: bool,
    phase: BotLivePhase,
    entries: Vec<BotTranscriptEntry>,
    plan: Option<Value>,
    plan_rev: u64,
    connect_cards: HashMap<String, String>,
    pending_approvals: HashSet<String>,
    pending_questions: HashSet<String>,
    pending_handoffs: HashSet<String>,
    pending_access: HashSet<String>,
    pending_issues: HashSet<String>,
    pending_plan: bool,
    queued_person_ids: Vec<String>,
    subscribers: HashMap<u64, Arc<dyn Fn(BotLiveEvent) + Send + Sync>>,
}

impl Default for BotState {
    fn default() -> Self {
        Self {
            epoch: 1,
            seq: 0,
            deleted: false,
            paused: false,
            unavailable: false,
            phase: BotLivePhase::Idle,
            entries: Vec::new(),
            plan: None,
            plan_rev: 0,
            connect_cards: HashMap::new(),
            pending_approvals: HashSet::new(),
            pending_questions: HashSet::new(),
            pending_handoffs: HashSet::new(),
            pending_access: HashSet::new(),
            pending_issues: HashSet::new(),
            pending_plan: false,
            queued_person_ids: Vec::new(),
            subscribers: HashMap::new(),
        }
    }
}

impl BotState {
    fn needs_you(&self) -> bool {
        if self.unavailable || self.deleted {
            return false;
        }
        !self.pending_approvals.is_empty()
            || !self.pending_questions.is_empty()
            || !self.pending_handoffs.is_empty()
            || !self.pending_access.is_empty()
            || !self.pending_issues.is_empty()
            || self.pending_plan
    }

    fn snapshot(&self) -> BotLiveEvent {
        BotLiveEvent::Snapshot {
            epoch: self.epoch,
            seq: self.seq,
            entries: self.entries.clone(),
            phase: self.phase.clone(),
            needs_you: self.needs_you(),
            paused: self.paused,
            plan: self.plan.clone(),
            connect_cards: self.connect_cards.clone(),
            queued_person_ids: self.queued_person_ids.clone(),
        }
    }

    fn broadcast(&self, event: BotLiveEvent) {
        for cb in self.subscribers.values() {
            cb(event.clone());
        }
    }
}

/// Multi-window live projection for Bot sessions (`createBotLiveProjection`).
#[derive(Clone, Default)]
pub struct BotLiveProjection {
    bots: Arc<Mutex<HashMap<String, BotState>>>,
    next_sub_id: Arc<AtomicU64>,
}

/// Construct a new [`BotLiveProjection`].
pub fn create_bot_live_projection() -> BotLiveProjection {
    BotLiveProjection::default()
}

impl BotLiveProjection {
    /// Subscribe a window to `bot_id`; immediately delivers a current snapshot unless deleted.
    pub fn subscribe(&self, bot_id: &str, listener: Arc<dyn Fn(BotLiveEvent) + Send + Sync>) -> Result<u64, String> {
        let mut map = self.bots.lock().unwrap_or_else(|e| e.into_inner());
        let state = map.entry(bot_id.to_owned()).or_default();
        if state.deleted {
            return Err(format!("Bot {bot_id} was deleted"));
        }
        let sub_id = self.next_sub_id.fetch_add(1, Ordering::SeqCst) + 1;
        let snap = state.snapshot();
        state.subscribers.insert(sub_id, Arc::clone(&listener));
        drop(map);
        listener(snap);
        Ok(sub_id)
    }

    /// Remove one window subscription without disturbing other windows on the same Bot.
    pub fn unsubscribe(&self, bot_id: &str, sub_id: u64) {
        let mut map = self.bots.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(state) = map.get_mut(bot_id) {
            state.subscribers.remove(&sub_id);
        }
    }

    /// Reopen `bot_id`'s session: bump epoch and re-send a fresh snapshot to every subscriber.
    pub fn reopen(&self, bot_id: &str) {
        let mut map = self.bots.lock().unwrap_or_else(|e| e.into_inner());
        let state = map.entry(bot_id.to_owned()).or_default();
        if state.deleted {
            return;
        }
        state.epoch += 1;
        let snap = state.snapshot();
        state.broadcast(snap);
    }

    /// Append one or more transcript entries; bursts > `BOT_LIVE_COLLAPSE_THRESHOLD` collapse into one snapshot.
    pub fn push_entries(&self, bot_id: &str, entries: Vec<BotTranscriptEntry>) {
        let mut map = self.bots.lock().unwrap_or_else(|e| e.into_inner());
        let state = map.entry(bot_id.to_owned()).or_default();
        if state.deleted || entries.is_empty() {
            return;
        }
        if entries.len() > BOT_LIVE_COLLAPSE_THRESHOLD {
            state.entries.extend(entries);
            state.seq += 1;
            let snap = state.snapshot();
            state.broadcast(snap);
            return;
        }
        for entry in entries {
            state.entries.push(entry.clone());
            state.seq += 1;
            state.broadcast(BotLiveEvent::Delta { epoch: state.epoch, seq: state.seq, entry });
        }
    }

    /// Update the Bot's live activity phase.
    pub fn set_phase(&self, bot_id: &str, phase: BotLivePhase) {
        let mut map = self.bots.lock().unwrap_or_else(|e| e.into_inner());
        let state = map.entry(bot_id.to_owned()).or_default();
        if state.deleted || state.phase == phase {
            return;
        }
        state.phase = phase.clone();
        state.seq += 1;
        state.broadcast(BotLiveEvent::Phase { epoch: state.epoch, seq: state.seq, phase });
    }

    /// Announce a Stop intent: ignored if the Bot is currently idle so the next reply never starts at Stopping.
    pub fn announce_stop(&self, bot_id: &str) -> bool {
        let mut map = self.bots.lock().unwrap_or_else(|e| e.into_inner());
        let state = map.entry(bot_id.to_owned()).or_default();
        if state.deleted || state.phase == BotLivePhase::Idle {
            return false;
        }
        state.phase = BotLivePhase::Stopping;
        state.seq += 1;
        state.broadcast(BotLiveEvent::Phase { epoch: state.epoch, seq: state.seq, phase: BotLivePhase::Stopping });
        true
    }

    /// Announce a Resume carried out by the session.
    pub fn announce_resume(&self, bot_id: &str) {
        self.set_phase(bot_id, BotLivePhase::Resuming);
    }

    /// Update plan state; deduplicates identical revisions and updates only the plan & sequence.
    pub fn emit_plan(&self, bot_id: &str, revision: u64, plan: Option<Value>, waiting: bool) {
        let mut map = self.bots.lock().unwrap_or_else(|e| e.into_inner());
        let state = map.entry(bot_id.to_owned()).or_default();
        if state.deleted || (revision <= state.plan_rev && state.plan == plan) {
            return;
        }
        state.plan_rev = revision;
        state.plan = plan.clone();
        state.pending_plan = waiting && plan.is_some();
        state.seq += 1;
        state.broadcast(BotLiveEvent::Plan { epoch: state.epoch, seq: state.seq, plan });
    }

    /// Update a connect card's status and notify subscribers if changed.
    pub fn set_connect_card(&self, bot_id: &str, card_id: &str, status: &str) {
        let mut map = self.bots.lock().unwrap_or_else(|e| e.into_inner());
        let state = map.entry(bot_id.to_owned()).or_default();
        if state.deleted {
            return;
        }
        if state.connect_cards.get(card_id).map(String::as_str) == Some(status) {
            return;
        }
        state.connect_cards.insert(card_id.to_owned(), status.to_owned());
        state.seq += 1;
        state.broadcast(BotLiveEvent::ConnectCard {
            epoch: state.epoch,
            seq: state.seq,
            card_id: card_id.to_owned(),
            status: status.to_owned(),
        });
    }

    /// Track pending waiting cards (approval/question/handoff/access/issue).
    pub fn set_waiting(&self, bot_id: &str, kind: &str, id: &str, open: bool) {
        let mut map = self.bots.lock().unwrap_or_else(|e| e.into_inner());
        let state = map.entry(bot_id.to_owned()).or_default();
        let set = match kind {
            "approval" => &mut state.pending_approvals,
            "question" => &mut state.pending_questions,
            "handoff" => &mut state.pending_handoffs,
            "access" => &mut state.pending_access,
            "issue" => &mut state.pending_issues,
            _ => return,
        };
        if open {
            set.insert(id.to_owned());
        } else {
            set.remove(id);
        }
    }

    /// Set paused state on `bot_id`.
    pub fn set_paused(&self, bot_id: &str, paused: bool) {
        let mut map = self.bots.lock().unwrap_or_else(|e| e.into_inner());
        let state = map.entry(bot_id.to_owned()).or_default();
        state.paused = paused;
        if paused {
            state.phase = BotLivePhase::Idle;
        }
    }

    /// Set unavailable state (e.g. profile held by another Aiden process); unavailable Bots never report `needs_you`.
    pub fn set_unavailable(&self, bot_id: &str, unavailable: bool) {
        let mut map = self.bots.lock().unwrap_or_else(|e| e.into_inner());
        let state = map.entry(bot_id.to_owned()).or_default();
        state.unavailable = unavailable;
    }

    /// Mark `bot_id` deleted: sends nothing more to open windows and refuses future subscribes.
    pub fn mark_deleted(&self, bot_id: &str) {
        let mut map = self.bots.lock().unwrap_or_else(|e| e.into_inner());
        let state = map.entry(bot_id.to_owned()).or_default();
        state.deleted = true;
        state.subscribers.clear();
    }

    /// Whether `bot_id` currently needs the person (`needsYou`), agreeing with [`list_summary`].
    pub fn needs_you(&self, bot_id: &str) -> bool {
        let map = self.bots.lock().unwrap_or_else(|e| e.into_inner());
        map.get(bot_id).is_some_and(BotState::needs_you)
    }

    /// Compute the sidebar [`BotListSummary`] for `bot_id`.
    pub fn list_summary(&self, bot_id: &str) -> BotListSummary {
        let map = self.bots.lock().unwrap_or_else(|e| e.into_inner());
        match map.get(bot_id) {
            Some(state) => BotListSummary {
                bot_id: bot_id.to_owned(),
                last_reply_at: last_bot_reply_time(&state.entries),
                needs_you: state.needs_you(),
                paused: state.paused,
                unavailable: state.unavailable,
            },
            None => BotListSummary {
                bot_id: bot_id.to_owned(),
                last_reply_at: None,
                needs_you: false,
                paused: false,
                unavailable: false,
            },
        }
    }
}

// =========================================================================
// Full live projection & rich transcript entries (`live-projection.ts`)
// =========================================================================

/// Entry kind for a Bot connect card (`BOT_CONNECT_CARD_ENTRY_KIND`).
pub const BOT_CONNECT_CARD_ENTRY_KIND: &str = "aiden.connect-card";
/// Entry kind for a shared image (`BOT_SHARED_IMAGE_ENTRY_KIND`).
pub const BOT_SHARED_IMAGE_ENTRY_KIND: &str = "aiden.bot-shared-image";
/// Entry kind for a peer message (`BOT_PEER_MESSAGE_ENTRY_KIND`).
pub const BOT_PEER_MESSAGE_ENTRY_KIND: &str = "aiden.peer-message";
/// Entry kind for a memory tidy entry.
pub const BOT_MEMORY_TIDY_ENTRY_KIND: &str = "aiden.memory-tidy";
/// Maximum undelivered events before collapsing to a fresh snapshot (`BOT_LIVE_MAX_PENDING_EVENTS`).
pub const BOT_LIVE_MAX_PENDING_EVENTS: usize = 100;
/// Maximum recent reply timestamps returned in summaries (`BOT_RECENT_REPLY_LIMIT`).
pub const BOT_RECENT_REPLY_LIMIT: usize = 100;
/// Maximum chars for Bot message request/reply display (`BOT_MESSAGE_LIMITS`).
pub const BOT_MESSAGE_DISPLAY_CHARS: usize = 8_000;
/// Maximum chars for a Bot memory entry (`BOT_MEMORY_LIMITS.entryChars`).
pub const BOT_MEMORY_ENTRY_CHARS: usize = 500;
/// Tool name whose successful saves show "Memory updated".
const MEMORY_TOOL_NAME: &str = "bot_memory";
/// What a failed turn says (`BOT_FAILED_TURN_TEXT`).
pub const BOT_FAILED_TURN_TEXT: &str = "I couldn't finish that reply.";

/// Tool call projected onto a [`LiveTranscriptEntry::Assistant`] (`BotTranscriptToolCall`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotTranscriptToolCall {
    pub id: String,
    pub name: String,
    pub kind: BotToolPhase,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
}

/// Connect card status (`ConnectCardStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotConnectCardStatus {
    Pending,
    Connected,
    Dismissed,
    NeedsAccess,
}

/// Connect card entry payload (`ConnectCardEntry`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotConnectCardEntry {
    pub plugin_id: String,
    pub reason: String,
    pub status: BotConnectCardStatus,
}

/// Routine proposal status (`BotRoutineProposalStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotRoutineProposalStatus {
    Pending,
    Accepted,
    Dismissed,
}

/// Routine proposal status entry payload (`BotRoutineProposalStatusEntryData`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRoutineProposalStatusEntryData {
    pub proposal_id: String,
    pub status: BotRoutineProposalStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routine_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<String>,
}

/// Skill proposal status (`BotSkillProposalStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotSkillProposalStatus {
    Pending,
    Added,
    Dismissed,
}

/// Settings change card status (`"pending" | BotSettingsChangeStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotSettingsChangeCardStatus {
    Pending,
    Applied,
    Restored,
    UndoRefused,
    Edited,
    Dismissed,
}

impl From<BotSettingsChangeStatus> for BotSettingsChangeCardStatus {
    fn from(value: BotSettingsChangeStatus) -> Self {
        match value {
            BotSettingsChangeStatus::Applied => Self::Applied,
            BotSettingsChangeStatus::Restored => Self::Restored,
            BotSettingsChangeStatus::UndoRefused => Self::UndoRefused,
            BotSettingsChangeStatus::Edited => Self::Edited,
            BotSettingsChangeStatus::Dismissed => Self::Dismissed,
        }
    }
}

/// Lesson card status (`"pending" | "active" | "dismissed" | "retired"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotLessonCardStatus {
    Pending,
    Active,
    Dismissed,
    Retired,
}

/// Lesson card data (`BotLessonCardData`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotLessonCardData {
    pub lesson_id: String,
    pub cue: String,
    pub lesson: String,
    pub component: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routine_id: Option<String>,
}

/// Issue card status (`"open" | BotIssueResolution`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotIssueCardStatus {
    Open,
    Fixed,
    Dismissed,
    Superseded,
}

impl From<BotIssueResolution> for BotIssueCardStatus {
    fn from(value: BotIssueResolution) -> Self {
        match value {
            BotIssueResolution::Fixed => Self::Fixed,
            BotIssueResolution::Dismissed => Self::Dismissed,
            BotIssueResolution::Superseded => Self::Superseded,
        }
    }
}

/// Validated Bot message status payload (`BotMessageStatusEntryData`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotMessageStatusEntryData {
    pub delivery_id: String,
    pub bot_id: String,
    pub bot_name: String,
    pub outcome: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// Validated peer transcript data (`BotPeerTranscriptData`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotPeerTranscriptData {
    pub exchange_id: String,
    pub direction: String,
    pub peer_bot_id: String,
    pub peer_name: String,
    pub message_kind: String,
    #[serde(rename = "final", default, skip_serializing_if = "Option::is_none")]
    pub is_final: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<i64>,
}

/// Full projected Bot transcript entry matching TS `BotTranscriptEntry` in `renderer/shared/bot-live.ts`.
#[derive(Debug, Clone, PartialEq)]
pub enum LiveTranscriptEntry {
    Peer {
        id: String,
        exchange_id: String,
        direction: String,
        peer_bot_id: String,
        peer_name: String,
        message_kind: String,
        is_final: Option<bool>,
        at: Option<i64>,
    },
    BotMessage {
        id: String,
        kind: String,
        bot_id: String,
        bot_name: String,
        text: String,
        at: Option<i64>,
    },
    BotMessageStatus {
        id: String,
        data: BotMessageStatusEntryData,
        at: Option<i64>,
    },
    User {
        id: String,
        text: String,
        image_count: usize,
        at: Option<i64>,
    },
    Routine {
        id: String,
        label: String,
        text: String,
        at: Option<i64>,
    },
    Assistant {
        id: String,
        text: String,
        tool_calls: Vec<BotTranscriptToolCall>,
        stop_reason: String,
        error_message: Option<String>,
        at: Option<i64>,
    },
    ToolResult {
        id: String,
        tool_call_id: String,
        tool_name: String,
        is_error: bool,
        status: BotToolResultStatus,
        duration_ms: Option<i64>,
        at: Option<i64>,
    },
    Notice {
        id: String,
        notice: String,
    },
    ConnectCard {
        id: String,
        card: BotConnectCardEntry,
    },
    QuestionAnswer {
        id: String,
        text: String,
        at: Option<i64>,
    },
    HandoffResult {
        id: String,
        kind: BotHandoffKind,
        outcome: BotHandoffOutcome,
        action: String,
        note: Option<String>,
        origin: Option<String>,
        at: Option<i64>,
    },
    File {
        id: String,
        path: String,
        operation: String,
        at: Option<i64>,
    },
    SharedImage {
        id: String,
        name: String,
        mime_type: String,
        size: u64,
        data: String,
    },
    FailedTurn {
        id: String,
        retry_text: Option<String>,
        error_message: Option<String>,
        at: Option<i64>,
    },
    MemoryUpdate {
        id: String,
        targets: Vec<String>,
        source: String,
        text: Option<String>,
        at: Option<i64>,
    },
    RoutineProposal {
        id: String,
        proposal: BotRoutineProposalEntryData,
        status: BotRoutineProposalStatus,
        routine_id: Option<String>,
        superseded_by: Option<String>,
        at: Option<i64>,
    },
    LessonProposal {
        id: String,
        lesson: BotLessonCardData,
        status: BotLessonCardStatus,
        at: Option<i64>,
    },
    LessonLearned {
        id: String,
        lesson: BotLessonCardData,
        status: BotLessonCardStatus,
        at: Option<i64>,
    },
    MemoryTidy {
        id: String,
        change_id: Option<String>,
        at: Option<i64>,
    },
    WakeUp {
        id: String,
        wake_up_id: String,
        fire_at: i64,
        at: Option<i64>,
    },
    SettingsChange {
        id: String,
        change: BotSettingsChangeEntryData,
        status: BotSettingsChangeCardStatus,
        at: Option<i64>,
    },
    SkillProposal {
        id: String,
        proposal: BotSkillProposalCard,
        status: BotSkillProposalStatus,
        at: Option<i64>,
    },
    Issue {
        id: String,
        issue: BotIssue,
        status: BotIssueCardStatus,
        at: Option<i64>,
    },
    RoutinesSkipped {
        id: String,
        since: i64,
        routines: Vec<BotSkippedRoutine>,
        at: Option<i64>,
    },
    /// Connectors the Bot may use that this turn worked without.
    ConnectorsLeftOut {
        id: String,
        connectors: Vec<BotLeftOutConnector>,
    },
}

impl LiveTranscriptEntry {
    /// Entry identifier string.
    pub fn id(&self) -> &str {
        match self {
            Self::Peer { id, .. }
            | Self::BotMessage { id, .. }
            | Self::BotMessageStatus { id, .. }
            | Self::User { id, .. }
            | Self::Routine { id, .. }
            | Self::Assistant { id, .. }
            | Self::ToolResult { id, .. }
            | Self::Notice { id, .. }
            | Self::ConnectCard { id, .. }
            | Self::QuestionAnswer { id, .. }
            | Self::HandoffResult { id, .. }
            | Self::File { id, .. }
            | Self::SharedImage { id, .. }
            | Self::FailedTurn { id, .. }
            | Self::MemoryUpdate { id, .. }
            | Self::RoutineProposal { id, .. }
            | Self::LessonProposal { id, .. }
            | Self::LessonLearned { id, .. }
            | Self::MemoryTidy { id, .. }
            | Self::WakeUp { id, .. }
            | Self::SettingsChange { id, .. }
            | Self::SkillProposal { id, .. }
            | Self::Issue { id, .. }
            | Self::RoutinesSkipped { id, .. }
            | Self::ConnectorsLeftOut { id, .. } => id,
        }
    }

    fn outlives_silent_turn(&self) -> bool {
        matches!(
            self,
            Self::BotMessageStatus { .. }
                | Self::ConnectCard { .. }
                | Self::MemoryUpdate { .. }
                | Self::RoutineProposal { .. }
                | Self::SkillProposal { .. }
                | Self::SettingsChange { .. }
                | Self::LessonProposal { .. }
                | Self::LessonLearned { .. }
                | Self::MemoryTidy { .. }
                | Self::WakeUp { .. }
                | Self::RoutinesSkipped { .. }
                | Self::Issue { .. }
        )
    }

    fn is_silent_answer(&self) -> bool {
        matches!(
            self,
            Self::Assistant { text, tool_calls, .. }
                if tool_calls.is_empty() && text.trim() == BOT_ROUTINE_SILENT_TOKEN
        )
    }
}

fn slice_chars(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

fn text_of_content(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => {
            let mut out = String::new();
            for part in parts {
                if part.get("type").and_then(Value::as_str) == Some("text")
                    && let Some(t) = part.get("text").and_then(Value::as_str)
                {
                    out.push_str(t);
                }
            }
            out
        }
        _ => String::new(),
    }
}

fn image_count_of_content(content: &Value) -> usize {
    match content {
        Value::Array(parts) => {
            parts.iter().filter(|part| part.get("type").and_then(Value::as_str) == Some("image")).count()
        }
        _ => 0,
    }
}

fn msg_timestamp(msg: &Value) -> Option<i64> {
    msg.get("timestamp").and_then(|v| v.as_i64().or_else(|| v.as_f64().filter(|f| f.is_finite()).map(|f| f as i64)))
}

fn normalize_stop_reason(raw: Option<&str>) -> String {
    match raw {
        Some(r @ ("stop" | "length" | "toolUse" | "error" | "aborted")) => r.to_owned(),
        _ => "other".to_owned(),
    }
}

/// Parse and validate `BotPeerTranscriptData` (`parseBotPeerTranscriptData`).
pub fn parse_bot_peer_transcript_data(raw: &Value) -> Result<BotPeerTranscriptData, String> {
    let Some(obj) = raw.as_object() else {
        return Err("Invalid peer record.".to_owned());
    };
    const REQUIRED: [&str; 5] = ["exchangeId", "direction", "peerBotId", "peerName", "messageKind"];
    const OPTIONAL: [&str; 2] = ["at", "final"];
    for req in REQUIRED {
        if !obj.contains_key(req) {
            return Err("Invalid peer fields.".to_owned());
        }
    }
    for key in obj.keys() {
        if !REQUIRED.contains(&key.as_str()) && !OPTIONAL.contains(&key.as_str()) {
            return Err("Invalid peer fields.".to_owned());
        }
    }
    let valid_peer_id = |s: &str| {
        !s.is_empty()
            && s.len() <= 160
            && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
    };
    let exchange_id = obj
        .get("exchangeId")
        .and_then(Value::as_str)
        .filter(|s| valid_peer_id(s))
        .ok_or_else(|| "Invalid peer identity.".to_owned())?
        .to_owned();
    let direction = match obj.get("direction").and_then(Value::as_str) {
        Some(d @ ("sent" | "received")) => d.to_owned(),
        _ => return Err("Invalid peer choice.".to_owned()),
    };
    let peer_bot_id = obj
        .get("peerBotId")
        .and_then(Value::as_str)
        .filter(|s| valid_peer_id(s))
        .ok_or_else(|| "Invalid peer identity.".to_owned())?
        .to_owned();
    let peer_name = obj
        .get("peerName")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty() && !s.contains('\0') && s.chars().count() <= 160 && s.len() <= 640)
        .ok_or_else(|| "Invalid peer text.".to_owned())?
        .to_owned();
    let message_kind = match obj.get("messageKind").and_then(Value::as_str) {
        Some(k @ ("request" | "question" | "status" | "fyi" | "result")) => k.to_owned(),
        _ => return Err("Invalid peer choice.".to_owned()),
    };
    let is_final = match obj.get("final") {
        None => None,
        Some(Value::Bool(true)) if message_kind == "result" => Some(true),
        _ => return Err("Invalid final peer marker.".to_owned()),
    };
    let at = match obj.get("at") {
        None => None,
        Some(v) => {
            let n = v.as_i64().filter(|&n| n >= 0).ok_or_else(|| "Invalid peer timestamp.".to_owned())?;
            Some(n)
        }
    };
    Ok(BotPeerTranscriptData { exchange_id, direction, peer_bot_id, peer_name, message_kind, is_final, at })
}

fn bot_message_input_of(value: Option<&Value>) -> Option<(String, String, String, String)> {
    let data = value?.as_object()?;
    let kind = match data.get("kind").and_then(Value::as_str)? {
        k @ ("request" | "reply") => k.to_owned(),
        _ => return None,
    };
    let delivery_id = data.get("deliveryId").and_then(Value::as_str).filter(|s| !s.is_empty())?;
    let _ = delivery_id;
    let bot_id = data.get("botId").and_then(Value::as_str).filter(|s| !s.is_empty())?.to_owned();
    let bot_name = slice_chars(data.get("botName").and_then(Value::as_str)?, 80);
    let text = slice_chars(data.get("text").and_then(Value::as_str)?, BOT_MESSAGE_DISPLAY_CHARS);
    let deadline = data.get("deadline")?.as_f64().filter(|f| f.is_finite())?;
    let _ = deadline;
    Some((kind, bot_id, bot_name, text))
}

fn bot_message_status_of(value: Option<&Value>) -> Option<BotMessageStatusEntryData> {
    let data = value?.as_object()?;
    let delivery_id = data.get("deliveryId").and_then(Value::as_str)?.to_owned();
    let bot_id = data.get("botId").and_then(Value::as_str)?.to_owned();
    let bot_name = slice_chars(data.get("botName").and_then(Value::as_str)?, 80);
    let outcome = match data.get("outcome").and_then(Value::as_str)? {
        o @ ("waiting_approval" | "silent" | "expired" | "gave_up" | "failed" | "replied_while_paused") => o.to_owned(),
        _ => return None,
    };
    let wait_id = match data.get("waitId") {
        None => None,
        Some(Value::String(s)) => Some(s.clone()),
        _ => return None,
    };
    let summary = data.get("summary").and_then(Value::as_str).map(|s| slice_chars(s, 160));
    let text = data.get("text").and_then(Value::as_str).map(|s| slice_chars(s, BOT_MESSAGE_DISPLAY_CHARS));
    Some(BotMessageStatusEntryData { delivery_id, bot_id, bot_name, outcome, wait_id, summary, text })
}

fn connect_card_of(value: Option<&Value>) -> Option<BotConnectCardEntry> {
    let data = value?.as_object()?;
    let plugin_id = data.get("pluginId").and_then(Value::as_str)?.to_owned();
    let reason = data.get("reason").and_then(Value::as_str)?.to_owned();
    let status = match data.get("status").and_then(Value::as_str) {
        Some("connected") => BotConnectCardStatus::Connected,
        Some("dismissed") => BotConnectCardStatus::Dismissed,
        Some("needs_access") => BotConnectCardStatus::NeedsAccess,
        _ => BotConnectCardStatus::Pending,
    };
    Some(BotConnectCardEntry { plugin_id, reason, status })
}

fn shared_image_of(value: Option<&Value>) -> Option<(String, String, u64, String)> {
    let data = value?.as_object()?;
    let name = data.get("name").and_then(Value::as_str)?.to_owned();
    let mime_type = data.get("mimeType").and_then(Value::as_str).filter(|m| m.starts_with("image/"))?.to_owned();
    let image_data = data.get("data").and_then(Value::as_str)?.to_owned();
    let size = data.get("size").and_then(Value::as_u64)?;
    Some((name, mime_type, size, image_data))
}

fn memory_targets_of(value: Option<&Value>) -> Vec<String> {
    let Some(arr) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr {
        if let Some(t @ ("memory" | "user")) = item.as_str()
            && !out.iter().any(|existing: &String| existing == t)
        {
            out.push(t.to_owned());
        }
    }
    out
}

fn memory_review_of(value: Option<&Value>) -> Option<(String, Vec<String>)> {
    let data = value?.as_object()?;
    let source = match data.get("source").and_then(Value::as_str)? {
        s @ ("review" | "compaction") => s.to_owned(),
        _ => return None,
    };
    let added = data.get("added").and_then(|v| v.as_f64())?;
    if added <= 0.0 {
        return None;
    }
    Some((source, memory_targets_of(data.get("targets"))))
}

fn memory_save_of(details: Option<&Value>) -> Option<Vec<String>> {
    let data = details?.as_object()?;
    let changed = data.get("changed").and_then(|v| v.as_f64())?;
    if changed <= 0.0 {
        return None;
    }
    Some(memory_targets_of(data.get("targets")))
}

fn memory_text_of(args: &Value) -> String {
    let Some(ops) = args.get("operations").and_then(Value::as_array) else {
        return String::new();
    };
    let mut written = Vec::new();
    for op in ops {
        let Some(obj) = op.as_object() else {
            continue;
        };
        let action = obj.get("action").and_then(Value::as_str);
        if !matches!(action, Some("add" | "replace")) {
            continue;
        }
        if let Some(content) = obj.get("content").and_then(Value::as_str) {
            let trimmed = content.trim();
            if !trimmed.is_empty() {
                written.push(trimmed);
            }
        }
    }
    let joined = written.join("\n");
    let capped: String = joined.chars().take(BOT_MEMORY_ENTRY_CHARS).collect();
    capped.trim().to_owned()
}

fn routine_proposal_of(value: Option<&Value>) -> Option<BotRoutineProposalEntryData> {
    let card = read_stored_card(value?)?;
    let obj = card.as_object()?;
    for key in ["proposalId", "name", "prompt", "label"] {
        obj.get(key)?.as_str()?;
    }
    if let Some(reason) = obj.get("reason")
        && !reason.is_string()
    {
        return None;
    }
    let has_trigger = obj.get("trigger").is_some_and(Value::is_object);
    let has_schedule =
        obj.get("schedule").is_some_and(Value::is_object) && obj.get("timezone").is_some_and(Value::is_string);
    if has_trigger == has_schedule {
        return None;
    }
    if has_trigger && (obj.contains_key("schedule") || obj.contains_key("timezone")) {
        return None;
    }
    serde_json::from_value(card).ok()
}

fn routine_proposal_status_of(value: Option<&Value>) -> Option<BotRoutineProposalStatusEntryData> {
    let obj = value?.as_object()?;
    let proposal_id = obj.get("proposalId")?.as_str()?.to_owned();
    let status = match obj.get("status")?.as_str()? {
        "accepted" => BotRoutineProposalStatus::Accepted,
        "dismissed" => BotRoutineProposalStatus::Dismissed,
        _ => return None,
    };
    let routine_id = match obj.get("routineId") {
        None => None,
        Some(Value::String(s)) => Some(s.clone()),
        _ => return None,
    };
    let superseded_by = match obj.get("supersededBy") {
        None => None,
        Some(Value::String(s)) if status == BotRoutineProposalStatus::Dismissed => Some(s.clone()),
        Some(Value::String(_)) => None,
        _ => return None,
    };
    Some(BotRoutineProposalStatusEntryData { proposal_id, status, routine_id, superseded_by })
}

fn skill_proposal_status_of(value: Option<&Value>) -> Option<(String, BotSkillProposalStatus)> {
    let obj = value?.as_object()?;
    let proposal_id = obj.get("proposalId")?.as_str()?.to_owned();
    let status = match obj.get("status")?.as_str()? {
        "added" => BotSkillProposalStatus::Added,
        "dismissed" => BotSkillProposalStatus::Dismissed,
        _ => return None,
    };
    Some((proposal_id, status))
}

fn lesson_card_of(value: Option<&Value>) -> Option<BotLessonCardData> {
    let obj = value?.as_object()?;
    let lesson_id = obj.get("lessonId")?.as_str()?.to_owned();
    let cue = obj.get("cue")?.as_str()?.to_owned();
    let lesson = obj.get("lesson")?.as_str()?.to_owned();
    let component = obj.get("component")?.as_str()?.to_owned();
    let routine_id = obj.get("routineId").and_then(Value::as_str).map(str::to_owned);
    Some(BotLessonCardData { lesson_id, cue, lesson, component, routine_id })
}

fn lesson_status_of(value: Option<&Value>) -> Option<(String, BotLessonCardStatus)> {
    let obj = value?.as_object()?;
    let lesson_id = obj.get("lessonId")?.as_str()?.to_owned();
    let status = match obj.get("status")?.as_str()? {
        "active" => BotLessonCardStatus::Active,
        "dismissed" => BotLessonCardStatus::Dismissed,
        "retired" => BotLessonCardStatus::Retired,
        _ => return None,
    };
    Some((lesson_id, status))
}

fn parse_produced_file(details: Option<&Value>, tool_name: &str) -> Option<(String, String)> {
    let produced = details?.get("producedFile")?.as_object()?;
    let rel_path = produced.get("relativePath").and_then(Value::as_str).filter(|p| !p.trim().is_empty())?;
    let operation = match produced.get("operation").and_then(Value::as_str) {
        Some(op @ ("written" | "edited")) => op.to_owned(),
        _ => {
            if tool_name == "edit_file" {
                "edited".to_owned()
            } else {
                "written".to_owned()
            }
        }
    };
    Some((rel_path.to_owned(), operation))
}

/// The person-facing answer text of a question tool result (`botQuestionAnswerText`).
pub fn bot_question_answer_text(details: Option<&Value>) -> Option<String> {
    let obj = details?.as_object()?;
    let text = obj.get("answerText")?.as_str()?;
    if text.trim().is_empty() { None } else { Some(text.to_owned()) }
}

/// Id of the failed-turn entry that follows a failed assistant entry (`botFailedTurnId`).
pub fn bot_failed_turn_id(assistant_entry_id: &str) -> String {
    format!("{assistant_entry_id}:failed")
}

/// The failed turn that Retry applies to: the newest entry, when it is a `FailedTurn` with `retry_text`.
pub fn bot_retryable_failed_turn(entries: &[LiveTranscriptEntry]) -> Option<&LiveTranscriptEntry> {
    match entries.last()? {
        entry @ LiveTranscriptEntry::FailedTurn { retry_text: Some(_), .. } => Some(entry),
        _ => None,
    }
}

/// How the newest turn ended (`botLastTurnEnd`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotLastTurnEnd {
    Failed,
    Stopped,
}

/// How the newest turn ended, read from the newest transcript entry (`botLastTurnEnd`).
pub fn bot_last_turn_end(entries: &[LiveTranscriptEntry]) -> Option<BotLastTurnEnd> {
    match entries.last()? {
        LiveTranscriptEntry::FailedTurn { .. } => Some(BotLastTurnEnd::Failed),
        LiveTranscriptEntry::Assistant { stop_reason, .. } if stop_reason == "aborted" => Some(BotLastTurnEnd::Stopped),
        LiveTranscriptEntry::ToolResult { status: BotToolResultStatus::Stopped, .. } => Some(BotLastTurnEnd::Stopped),
        _ => None,
    }
}

#[derive(Debug, Clone)]
struct PeerAttention {
    quiet: HashSet<String>,
    finals: HashMap<String, (String, Option<i64>)>,
}

fn peer_attention(entries: &[LiveTranscriptEntry]) -> PeerAttention {
    let mut quiet = HashSet::new();
    let mut finals = HashMap::new();
    let mut returns: HashMap<String, (usize, usize)> = HashMap::new();
    let mut start = 0usize;
    let mut unattended = false;
    let mut active_return_key: Option<String> = None;

    for (index, entry) in entries.iter().enumerate() {
        let is_input = matches!(entry, LiveTranscriptEntry::User { .. } | LiveTranscriptEntry::Routine { .. })
            || matches!(
                entry,
                LiveTranscriptEntry::Peer { is_final, direction, message_kind, .. }
                    if *is_final != Some(true)
                        && direction == "received"
                        && matches!(message_kind.as_str(), "request" | "question" | "result")
            );
        if is_input {
            if let Some(key) = active_return_key.take()
                && let Some(range) = returns.get_mut(&key)
            {
                range.1 = index;
            }
            start = index;
            unattended = matches!(entry, LiveTranscriptEntry::Peer { .. });
            if let LiveTranscriptEntry::Peer { exchange_id, message_kind, .. } = entry
                && message_kind == "result"
            {
                returns.insert(exchange_id.clone(), (index, entries.len()));
                active_return_key = Some(exchange_id.clone());
            }
        }
        if let LiveTranscriptEntry::Peer { direction, message_kind, .. } = entry
            && direction == "sent"
            && matches!(message_kind.as_str(), "request" | "question")
        {
            unattended = true;
            for candidate in &entries[start..index] {
                if let LiveTranscriptEntry::Assistant { id, .. } = candidate {
                    quiet.insert(id.clone());
                }
            }
        }
        if let LiveTranscriptEntry::Assistant { id, .. } = entry
            && unattended
        {
            quiet.insert(id.clone());
        }
        if let LiveTranscriptEntry::Peer { id, exchange_id, is_final: Some(true), at, .. } = entry {
            let mut answer: Option<(&str, Option<i64>)> = None;
            if let Some(&(range_start, range_end)) = returns.get(exchange_id) {
                let end = range_end.min(index);
                for candidate in &entries[(range_start + 1)..end] {
                    if let LiveTranscriptEntry::Assistant { text, at: ans_at, .. } = candidate
                        && !text.trim().is_empty()
                    {
                        answer = Some((text.as_str(), *ans_at));
                    }
                }
            }
            let final_text = answer.map(|(t, _)| t.to_owned()).unwrap_or_else(|| "Delegated task update".to_owned());
            let final_at = at.or_else(|| answer.and_then(|(_, a)| a));
            finals.insert(id.clone(), (final_text, final_at));
        }
    }
    PeerAttention { quiet, finals }
}

/// The newest person-facing reply timestamp; peer intermediates do not create unread attention (`botLastReplyAt`).
pub fn bot_last_reply_at(entries: &[LiveTranscriptEntry]) -> Option<i64> {
    let attention = peer_attention(entries);
    for entry in entries.iter().rev() {
        if let Some((_, Some(at))) = attention.finals.get(entry.id()) {
            return Some(*at);
        }
        if let LiveTranscriptEntry::Assistant { id, text, at: Some(at), .. } = entry
            && !attention.quiet.contains(id)
            && !text.trim().is_empty()
        {
            return Some(*at);
        }
    }
    None
}

/// When the newest person-facing replies arrived, newest first (`botRecentReplyTimes`).
pub fn bot_recent_reply_times(entries: &[LiveTranscriptEntry], limit: Option<usize>) -> Vec<i64> {
    let max = limit.unwrap_or(BOT_RECENT_REPLY_LIMIT);
    let attention = peer_attention(entries);
    let mut times = Vec::new();
    for entry in entries.iter().rev() {
        if times.len() >= max {
            break;
        }
        if let Some((_, Some(at))) = attention.finals.get(entry.id()) {
            times.push(*at);
        } else if let LiveTranscriptEntry::Assistant { id, text, at: Some(at), .. } = entry
            && !attention.quiet.contains(id)
            && !text.trim().is_empty()
        {
            times.push(*at);
        }
    }
    times
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Preview text and timestamp for a Bot list row (`botTranscriptPreview`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotTranscriptPreview {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<i64>,
}

/// The last thing worth previewing (`botTranscriptPreview`).
pub fn bot_transcript_preview(entries: &[LiveTranscriptEntry]) -> Option<BotTranscriptPreview> {
    let attention = peer_attention(entries);
    for entry in entries.iter().rev() {
        if let Some((text, at)) = attention.finals.get(entry.id()) {
            return Some(BotTranscriptPreview { text: one_line(text), at: *at });
        }
        match entry {
            LiveTranscriptEntry::Assistant { id, text, at, .. }
                if !attention.quiet.contains(id) && !text.trim().is_empty() =>
            {
                return Some(BotTranscriptPreview { text: one_line(text), at: *at });
            }
            LiveTranscriptEntry::User { text, image_count, at, .. } if !text.trim().is_empty() || *image_count > 0 => {
                let preview = if !text.trim().is_empty() {
                    one_line(text)
                } else if *image_count == 1 {
                    "Photo".to_owned()
                } else {
                    format!("{image_count} photos")
                };
                return Some(BotTranscriptPreview { text: preview, at: *at });
            }
            LiveTranscriptEntry::QuestionAnswer { text, at, .. } => {
                return Some(BotTranscriptPreview { text: one_line(text), at: *at });
            }
            LiveTranscriptEntry::HandoffResult { kind, outcome, action, origin, at, .. } => {
                let shared_kind = match kind {
                    BotHandoffKind::Action => aiden_shared::bots::handoffs::BotHandoffKind::Action,
                    BotHandoffKind::SignIn => aiden_shared::bots::handoffs::BotHandoffKind::SignIn,
                };
                let shared_outcome = match outcome {
                    BotHandoffOutcome::Done => aiden_shared::bots::handoffs::BotHandoffOutcome::Done,
                    BotHandoffOutcome::Skipped => aiden_shared::bots::handoffs::BotHandoffOutcome::Skipped,
                };
                let line = bot_handoff_result_line(shared_kind, shared_outcome, action, origin.as_deref());
                return Some(BotTranscriptPreview { text: one_line(&line), at: *at });
            }
            LiveTranscriptEntry::Routine { label, at, .. } => {
                return Some(BotTranscriptPreview { text: label.clone(), at: *at });
            }
            _ => {}
        }
    }
    None
}

/// Summary row produced by [`bot_transcript_rows_summary`] (`botTranscriptRows`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotTranscriptRow {
    HandoffResult { text: String },
    Recap { step_statuses: Vec<BotToolResultStatus> },
    Stopped,
    Other,
}

/// Compact row view matching `botTranscriptRows` for hand-off lines, recaps, and stopped lines.
pub fn bot_transcript_rows_summary(
    entries: &[LiveTranscriptEntry],
    partial: Option<&str>,
    running: bool,
    summary_level: bool,
) -> Vec<BotTranscriptRow> {
    let mut rows = Vec::new();
    let mut recap_statuses: Vec<BotToolResultStatus> = Vec::new();
    let flush_recap = |rows: &mut Vec<BotTranscriptRow>, statuses: &mut Vec<BotToolResultStatus>| {
        if !statuses.is_empty() {
            if summary_level {
                rows.push(BotTranscriptRow::Recap { step_statuses: std::mem::take(statuses) });
            } else {
                statuses.clear();
            }
        }
    };
    for entry in entries {
        match entry {
            LiveTranscriptEntry::ToolResult { status, .. } => {
                recap_statuses.push(*status);
            }
            LiveTranscriptEntry::HandoffResult { kind, outcome, action, origin, .. } => {
                flush_recap(&mut rows, &mut recap_statuses);
                let shared_kind = match kind {
                    BotHandoffKind::Action => aiden_shared::bots::handoffs::BotHandoffKind::Action,
                    BotHandoffKind::SignIn => aiden_shared::bots::handoffs::BotHandoffKind::SignIn,
                };
                let shared_outcome = match outcome {
                    BotHandoffOutcome::Done => aiden_shared::bots::handoffs::BotHandoffOutcome::Done,
                    BotHandoffOutcome::Skipped => aiden_shared::bots::handoffs::BotHandoffOutcome::Skipped,
                };
                rows.push(BotTranscriptRow::HandoffResult {
                    text: bot_handoff_result_line(shared_kind, shared_outcome, action, origin.as_deref()),
                });
            }
            LiveTranscriptEntry::Assistant { text, stop_reason, .. } => {
                if !text.trim().is_empty() {
                    flush_recap(&mut rows, &mut recap_statuses);
                    rows.push(BotTranscriptRow::Other);
                }
                if stop_reason == "aborted" {
                    flush_recap(&mut rows, &mut recap_statuses);
                    rows.push(BotTranscriptRow::Stopped);
                }
            }
            LiveTranscriptEntry::User { .. } | LiveTranscriptEntry::Routine { .. } => {
                flush_recap(&mut rows, &mut recap_statuses);
                rows.push(BotTranscriptRow::Other);
            }
            _ => {}
        }
    }
    flush_recap(&mut rows, &mut recap_statuses);
    if !running
        && partial.is_none()
        && matches!(bot_last_turn_end(entries), Some(BotLastTurnEnd::Stopped))
        && !matches!(rows.last(), Some(BotTranscriptRow::Stopped))
    {
        rows.push(BotTranscriptRow::Stopped);
    }
    rows
}

// =========================================================================
// Checkpointed active-turn transcript projection
// =========================================================================

#[derive(Default)]
struct ChangedStatusKeys {
    proposals: HashSet<String>,
    skills: HashSet<String>,
    settings: HashSet<String>,
    lessons: HashSet<String>,
    issues: HashSet<String>,
}

impl ChangedStatusKeys {
    fn is_empty(&self) -> bool {
        self.proposals.is_empty()
            && self.skills.is_empty()
            && self.settings.is_empty()
            && self.lessons.is_empty()
            && self.issues.is_empty()
    }
}

/// Stateful active-turn checkpoint for [`project_bot_transcript_full`] (`BotTranscriptCheckpoint`).
#[derive(Default)]
pub struct BotTranscriptCheckpoint {
    raw_prefix: Vec<EntryRecord>,
    prefix_entries: Vec<Arc<LiveTranscriptEntry>>,
    proposal_indices: HashMap<String, Vec<usize>>,
    skill_indices: HashMap<String, Vec<usize>>,
    settings_indices: HashMap<String, Vec<usize>>,
    lesson_indices: HashMap<String, Vec<usize>>,
    issue_indices: HashMap<String, Vec<usize>>,
    proposal_status: HashMap<String, BotRoutineProposalStatusEntryData>,
    skill_status: HashMap<String, BotSkillProposalStatus>,
    settings_status: HashMap<String, BotSettingsChangeCardStatus>,
    lesson_status: HashMap<String, BotLessonCardStatus>,
    issue_status: HashMap<String, BotIssueCardStatus>,
    issued: HashMap<String, usize>,
    prefix_call_keys: HashSet<String>,
    rule_handoffs: HashMap<String, (u64, BotHandoffResultDetails)>,
    result_call_keys: HashSet<String>,
    seen_bot_statuses: HashSet<String>,
    pending_routine: Option<String>,
    pending_hidden: bool,
    home_file_calls: HashSet<String>,
    call_started_at: HashMap<String, i64>,
    memory_call_text: HashMap<String, String>,
    emitted_rule_handoffs: HashSet<String>,
    handoff_row_ids: HashSet<String>,
}

/// Construct a new [`BotTranscriptCheckpoint`] (`createBotTranscriptCheckpoint`).
pub fn create_bot_transcript_checkpoint() -> BotTranscriptCheckpoint {
    BotTranscriptCheckpoint::default()
}

impl BotTranscriptCheckpoint {
    fn reset(&mut self) {
        *self = Self::default();
    }

    fn index_settled_card(&mut self, entry: &LiveTranscriptEntry, index: usize) {
        match entry {
            LiveTranscriptEntry::RoutineProposal { proposal, .. } => {
                self.proposal_indices.entry(proposal.proposal_id.clone()).or_default().push(index);
            }
            LiveTranscriptEntry::SkillProposal { proposal, .. } => {
                self.skill_indices.entry(proposal.proposal_id.clone()).or_default().push(index);
            }
            LiveTranscriptEntry::SettingsChange { change, .. } => {
                self.settings_indices.entry(change.change_id.clone()).or_default().push(index);
            }
            LiveTranscriptEntry::LessonProposal { lesson, .. } | LiveTranscriptEntry::LessonLearned { lesson, .. } => {
                self.lesson_indices.entry(lesson.lesson_id.clone()).or_default().push(index);
            }
            LiveTranscriptEntry::Issue { issue, .. } => {
                self.issue_indices.entry(issue.id.clone()).or_default().push(index);
            }
            _ => {}
        }
    }
}

fn tail_references_prefix_call(entries: &[EntryRecord], start_index: usize, cp: &BotTranscriptCheckpoint) -> bool {
    if cp.prefix_call_keys.is_empty() {
        return false;
    }
    let mut local_issued: HashMap<String, usize> = HashMap::new();
    let current_key = |tool_call_id: &str, local: &HashMap<String, usize>| -> String {
        let count = local.get(tool_call_id).copied().or_else(|| cp.issued.get(tool_call_id).copied()).unwrap_or(0);
        format!("{count}:{tool_call_id}")
    };
    for record in &entries[start_index..] {
        if record.kind == BOT_HANDOFF_RESULT_ENTRY_KIND {
            if let Some(result) = record.data.as_ref().and_then(bot_handoff_result_of)
                && let Some(ref tc_id) = result.tool_call_id
                && result.rule.is_some()
                && cp.prefix_call_keys.contains(&current_key(tc_id, &local_issued))
            {
                return true;
            }
        } else if record.kind == TOOL_RESULT_ENTRY_KIND {
            if let Some(msg) = record.model.first()
                && msg.get("role").and_then(Value::as_str) == Some("toolResult")
                && let Some(tc_id) = msg.get("toolCallId").and_then(Value::as_str)
                && cp.prefix_call_keys.contains(&current_key(tc_id, &local_issued))
            {
                return true;
            }
        } else if record.kind == ASSISTANT_ENTRY_KIND
            && let Some(msg) = record.model.first()
            && msg.get("role").and_then(Value::as_str) == Some("assistant")
            && let Some(parts) = msg.get("content").and_then(Value::as_array)
        {
            for part in parts {
                if part.get("type").and_then(Value::as_str) == Some("toolCall")
                    && let Some(id) = part.get("id").and_then(Value::as_str)
                {
                    let prev = local_issued.get(id).copied().or_else(|| cp.issued.get(id).copied()).unwrap_or(0);
                    local_issued.insert(id.to_owned(), prev + 1);
                }
            }
        }
    }
    false
}

fn project_range(
    entries: &[EntryRecord],
    start_index: usize,
    end_index: usize,
    mut base: Option<&mut BotTranscriptCheckpoint>,
    commit_to_base: bool,
) -> (Vec<Arc<LiveTranscriptEntry>>, Option<Vec<Arc<LiveTranscriptEntry>>>) {
    let has_prefix = base.as_ref().is_some_and(|b| !b.prefix_entries.is_empty());
    let mut changed = ChangedStatusKeys::default();

    let mut local_proposal_status: HashMap<String, BotRoutineProposalStatusEntryData> = HashMap::new();
    let mut local_skill_status: HashMap<String, BotSkillProposalStatus> = HashMap::new();
    let mut local_settings_status: HashMap<String, BotSettingsChangeCardStatus> = HashMap::new();
    let mut local_lesson_status: HashMap<String, BotLessonCardStatus> = HashMap::new();
    let mut local_issue_status: HashMap<String, BotIssueCardStatus> = HashMap::new();
    let mut local_rule_handoffs: HashMap<String, (u64, BotHandoffResultDetails)> = HashMap::new();
    let mut local_result_call_keys: HashSet<String> = HashSet::new();
    let mut pass1_issued: HashMap<String, usize> = HashMap::new();

    // Pass 1: collect status updates, rule handoffs, tool results, and issued call counts.
    for record in &entries[start_index..end_index] {
        if record.kind == BOT_LESSON_STATUS_ENTRY_KIND {
            if let Some((lesson_id, status)) = lesson_status_of(record.data.as_ref()) {
                if has_prefix {
                    changed.lessons.insert(lesson_id.clone());
                }
                if commit_to_base && let Some(b) = base.as_deref_mut() {
                    b.lesson_status.insert(lesson_id, status);
                } else {
                    local_lesson_status.insert(lesson_id, status);
                }
            }
            continue;
        }
        if record.kind == BOT_ROUTINE_PROPOSAL_STATUS_ENTRY_KIND {
            if let Some(status) = routine_proposal_status_of(record.data.as_ref()) {
                if has_prefix {
                    changed.proposals.insert(status.proposal_id.clone());
                }
                if commit_to_base && let Some(b) = base.as_deref_mut() {
                    b.proposal_status.insert(status.proposal_id.clone(), status);
                } else {
                    local_proposal_status.insert(status.proposal_id.clone(), status);
                }
            }
        } else if record.kind == BOT_SKILL_PROPOSAL_STATUS_ENTRY_KIND {
            if let Some((proposal_id, status)) = skill_proposal_status_of(record.data.as_ref()) {
                if has_prefix {
                    changed.skills.insert(proposal_id.clone());
                }
                if commit_to_base && let Some(b) = base.as_deref_mut() {
                    b.skill_status.insert(proposal_id, status);
                } else {
                    local_skill_status.insert(proposal_id, status);
                }
            }
        } else if record.kind == BOT_SETTINGS_CHANGE_STATUS_ENTRY_KIND {
            if let Some(status) = record.data.as_ref().and_then(bot_settings_change_status_of) {
                let card_status: BotSettingsChangeCardStatus = status.status.into();
                if has_prefix {
                    changed.settings.insert(status.change_id.clone());
                }
                if commit_to_base && let Some(b) = base.as_deref_mut() {
                    b.settings_status.insert(status.change_id, card_status);
                } else {
                    local_settings_status.insert(status.change_id, card_status);
                }
            }
        } else if record.kind == BOT_ISSUE_STATUS_ENTRY_KIND {
            if let Some(status) =
                record.data.as_ref().and_then(|d| aiden_json::to_value(d).ok()).and_then(|v| bot_issue_status_of(&v))
            {
                let card_status: BotIssueCardStatus = status.resolution.into();
                if has_prefix {
                    changed.issues.insert(status.issue_id.clone());
                }
                if commit_to_base && let Some(b) = base.as_deref_mut() {
                    b.issue_status.insert(status.issue_id, card_status);
                } else {
                    local_issue_status.insert(status.issue_id, card_status);
                }
            }
        } else if record.kind == BOT_HANDOFF_RESULT_ENTRY_KIND {
            if let Some(result) = record.data.as_ref().and_then(bot_handoff_result_of)
                && let Some(ref tc_id) = result.tool_call_id
                && result.rule.is_some()
            {
                let count = pass1_issued
                    .get(tc_id)
                    .copied()
                    .or_else(|| base.as_ref().and_then(|b| b.issued.get(tc_id).copied()))
                    .unwrap_or(0);
                let key = format!("{count}:{tc_id}");
                if commit_to_base && let Some(b) = base.as_deref_mut() {
                    b.rule_handoffs.insert(key.clone(), (record.id, result));
                    b.prefix_call_keys.insert(key);
                } else {
                    local_rule_handoffs.insert(key, (record.id, result));
                }
            }
        } else if record.kind == TOOL_RESULT_ENTRY_KIND {
            if let Some(msg) = record.model.first()
                && msg.get("role").and_then(Value::as_str) == Some("toolResult")
                && let Some(tc_id) = msg.get("toolCallId").and_then(Value::as_str)
            {
                let count = pass1_issued
                    .get(tc_id)
                    .copied()
                    .or_else(|| base.as_ref().and_then(|b| b.issued.get(tc_id).copied()))
                    .unwrap_or(0);
                let key = format!("{count}:{tc_id}");
                if commit_to_base && let Some(b) = base.as_deref_mut() {
                    b.result_call_keys.insert(key.clone());
                    b.prefix_call_keys.insert(key);
                } else {
                    local_result_call_keys.insert(key);
                }
            }
        } else if record.kind == ASSISTANT_ENTRY_KIND
            && let Some(msg) = record.model.first()
            && msg.get("role").and_then(Value::as_str) == Some("assistant")
            && let Some(parts) = msg.get("content").and_then(Value::as_array)
        {
            for part in parts {
                if part.get("type").and_then(Value::as_str) == Some("toolCall")
                    && let Some(id) = part.get("id").and_then(Value::as_str)
                {
                    let next = pass1_issued
                        .get(id)
                        .copied()
                        .or_else(|| base.as_ref().and_then(|b| b.issued.get(id).copied()))
                        .unwrap_or(0)
                        + 1;
                    pass1_issued.insert(id.to_owned(), next);
                    if commit_to_base && let Some(b) = base.as_deref_mut() {
                        b.prefix_call_keys.insert(format!("{next}:{id}"));
                    }
                }
            }
        }
    }

    // Revise settled prefix cards if any status changed in this range.
    let mut revised_prefix: Option<Vec<Arc<LiveTranscriptEntry>>> = None;
    if has_prefix
        && !changed.is_empty()
        && let Some(b) = base.as_deref_mut()
    {
        let mut target = if commit_to_base { Vec::new() } else { b.prefix_entries.clone() };
        let entries_mut: &mut Vec<Arc<LiveTranscriptEntry>> =
            if commit_to_base { &mut b.prefix_entries } else { &mut target };

        for proposal_id in &changed.proposals {
            let decided = local_proposal_status.get(proposal_id).or_else(|| b.proposal_status.get(proposal_id));
            if let Some(indices) = b.proposal_indices.get(proposal_id) {
                for &idx in indices {
                    if let Some(LiveTranscriptEntry::RoutineProposal {
                        id,
                        proposal,
                        status,
                        routine_id,
                        superseded_by,
                        at,
                    }) = entries_mut.get(idx).map(|e| e.as_ref())
                    {
                        let next_status = decided.map(|d| d.status).unwrap_or(BotRoutineProposalStatus::Pending);
                        let next_rid = decided.and_then(|d| d.routine_id.clone());
                        let next_sup = decided.and_then(|d| d.superseded_by.clone());
                        if *status != next_status || *routine_id != next_rid || *superseded_by != next_sup {
                            entries_mut[idx] = Arc::new(LiveTranscriptEntry::RoutineProposal {
                                id: id.clone(),
                                proposal: proposal.clone(),
                                status: next_status,
                                routine_id: next_rid,
                                superseded_by: next_sup,
                                at: *at,
                            });
                        }
                    }
                }
            }
        }
        for proposal_id in &changed.skills {
            let next_status = local_skill_status
                .get(proposal_id)
                .or_else(|| b.skill_status.get(proposal_id))
                .copied()
                .unwrap_or(BotSkillProposalStatus::Pending);
            if let Some(indices) = b.skill_indices.get(proposal_id) {
                for &idx in indices {
                    if let Some(LiveTranscriptEntry::SkillProposal { id, proposal, status, at }) =
                        entries_mut.get(idx).map(|e| e.as_ref())
                        && *status != next_status
                    {
                        entries_mut[idx] = Arc::new(LiveTranscriptEntry::SkillProposal {
                            id: id.clone(),
                            proposal: proposal.clone(),
                            status: next_status,
                            at: *at,
                        });
                    }
                }
            }
        }
        for change_id in &changed.settings {
            let next_status = local_settings_status
                .get(change_id)
                .or_else(|| b.settings_status.get(change_id))
                .copied()
                .unwrap_or(BotSettingsChangeCardStatus::Pending);
            if let Some(indices) = b.settings_indices.get(change_id) {
                for &idx in indices {
                    if let Some(LiveTranscriptEntry::SettingsChange { id, change, status, at }) =
                        entries_mut.get(idx).map(|e| e.as_ref())
                        && *status != next_status
                    {
                        entries_mut[idx] = Arc::new(LiveTranscriptEntry::SettingsChange {
                            id: id.clone(),
                            change: change.clone(),
                            status: next_status,
                            at: *at,
                        });
                    }
                }
            }
        }
        for lesson_id in &changed.lessons {
            let decided = local_lesson_status.get(lesson_id).or_else(|| b.lesson_status.get(lesson_id)).copied();
            if let Some(indices) = b.lesson_indices.get(lesson_id) {
                for &idx in indices {
                    match entries_mut.get(idx).map(|e| e.as_ref()) {
                        Some(LiveTranscriptEntry::LessonProposal { id, lesson, status, at }) => {
                            let next_status = decided.unwrap_or(BotLessonCardStatus::Pending);
                            if *status != next_status {
                                entries_mut[idx] = Arc::new(LiveTranscriptEntry::LessonProposal {
                                    id: id.clone(),
                                    lesson: lesson.clone(),
                                    status: next_status,
                                    at: *at,
                                });
                            }
                        }
                        Some(LiveTranscriptEntry::LessonLearned { id, lesson, status, at }) => {
                            let next_status = decided.unwrap_or(BotLessonCardStatus::Active);
                            if *status != next_status {
                                entries_mut[idx] = Arc::new(LiveTranscriptEntry::LessonLearned {
                                    id: id.clone(),
                                    lesson: lesson.clone(),
                                    status: next_status,
                                    at: *at,
                                });
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        for issue_id in &changed.issues {
            let decided = local_issue_status.get(issue_id).or_else(|| b.issue_status.get(issue_id)).copied();
            if let Some(indices) = b.issue_indices.get(issue_id) {
                for &idx in indices {
                    if let Some(LiveTranscriptEntry::Issue { id, issue, status, at }) =
                        entries_mut.get(idx).map(|e| e.as_ref())
                    {
                        let next_status =
                            decided.or_else(|| issue.resolution.map(Into::into)).unwrap_or(BotIssueCardStatus::Open);
                        if *status != next_status {
                            entries_mut[idx] = Arc::new(LiveTranscriptEntry::Issue {
                                id: id.clone(),
                                issue: issue.clone(),
                                status: next_status,
                                at: *at,
                            });
                        }
                    }
                }
            }
        }
        if !commit_to_base {
            revised_prefix = Some(target);
        }
    }

    // Pass 2: project entries in [start_index..end_index).
    let mut mapped: Vec<(LiveTranscriptEntry, Option<usize>)> = Vec::new();
    let mut turns: Vec<ProjectedTurn> = Vec::new();
    let mut current_turn: Option<usize> = None;

    let mut local_seen_bot_statuses: HashSet<String> = HashSet::new();
    let mut pending_routine = base.as_ref().and_then(|b| b.pending_routine.clone());
    let mut pending_hidden = base.as_ref().is_some_and(|b| b.pending_hidden);
    let mut local_home_file_calls: HashSet<String> = HashSet::new();
    let mut local_call_started_at: HashMap<String, i64> = HashMap::new();
    let mut local_memory_call_text: HashMap<String, String> = HashMap::new();
    let mut local_emitted_rule_handoffs: HashSet<String> = HashSet::new();
    let mut local_handoff_row_ids: HashSet<String> = HashSet::new();
    let mut pass2_issued: HashMap<String, usize> = HashMap::new();

    for record in &entries[start_index..end_index] {
        let id = record.id.to_string();
        if crate::bot_proactive_tools::is_routine_no_update_entry_kind(&record.kind) {
            continue;
        }
        if record.kind == BOT_NOTICE_ENTRY_KIND
            && let Some(data) = record.data.as_ref().and_then(Value::as_object)
        {
            match data.get("notice").and_then(Value::as_str) {
                Some("routine") => pending_routine = data.get("label").and_then(Value::as_str).map(str::to_owned),
                Some("hidden_input") => pending_hidden = true,
                Some("silent") => {
                    let iter = turns.iter().enumerate().map(|(i, t)| (i, t.entry_id.as_deref(), t.is_person));
                    if let Some(idx) = crate::bot_proactive_tools::resolve_silent_notice_target(data, iter) {
                        silence_turn(&mut turns, idx);
                    }
                }
                Some(notice @ ("interrupted" | "session_reset")) => {
                    mapped.push((LiveTranscriptEntry::Notice { id, notice: notice.to_owned() }, current_turn));
                }
                Some(CONNECTORS_LEFT_OUT_NOTICE) => {
                    let connectors = data.get("connectors").and_then(Value::as_array).into_iter().flatten();
                    let connectors: Vec<BotLeftOutConnector> =
                        connectors.filter_map(|entry| serde_json::from_value(entry.clone()).ok()).collect();
                    if !connectors.is_empty() {
                        mapped.push((LiveTranscriptEntry::ConnectorsLeftOut { id, connectors }, current_turn));
                    }
                }
                Some("routines_skipped") => {
                    if let Some(since) = data.get("since").and_then(Value::as_i64)
                        && let Some(arr) = data.get("routines").and_then(Value::as_array)
                    {
                        let routines: Vec<BotSkippedRoutine> = arr
                            .iter()
                            .filter_map(|r| serde_json::from_value(r.clone()).ok())
                            .filter(|r: &BotSkippedRoutine| r.count > 0)
                            .collect();
                        if !routines.is_empty() {
                            mapped.push((LiveTranscriptEntry::RoutinesSkipped { id, since, routines, at: None }, None));
                        }
                    }
                }
                _ => {}
            }
            continue;
        }
        if record.kind == BOT_MESSAGE_STATUS_ENTRY_KIND {
            if let Some(data) = bot_message_status_of(record.data.as_ref()) {
                let key = json!([&data.delivery_id, &data.outcome, data.wait_id.as_deref().unwrap_or("")]).to_string();
                let seen = local_seen_bot_statuses.contains(&key)
                    || base.as_ref().is_some_and(|b| b.seen_bot_statuses.contains(&key));
                if !seen {
                    if commit_to_base && let Some(b) = base.as_deref_mut() {
                        b.seen_bot_statuses.insert(key);
                    } else {
                        local_seen_bot_statuses.insert(key);
                    }
                    mapped.push((LiveTranscriptEntry::BotMessageStatus { id, data, at: None }, None));
                }
            }
            continue;
        }
        if record.kind == BOT_CONNECT_CARD_ENTRY_KIND {
            if let Some(card) = connect_card_of(record.data.as_ref()) {
                mapped.push((LiveTranscriptEntry::ConnectCard { id, card }, current_turn));
            }
            continue;
        }
        if record.kind == BOT_SHARED_IMAGE_ENTRY_KIND {
            if let Some((name, mime_type, size, data)) = shared_image_of(record.data.as_ref()) {
                mapped.push((LiveTranscriptEntry::SharedImage { id, name, mime_type, size, data }, current_turn));
            }
            continue;
        }
        if record.kind == BOT_MEMORY_REVIEW_ENTRY_KIND {
            if let Some((source, targets)) = memory_review_of(record.data.as_ref()) {
                mapped.push((
                    LiveTranscriptEntry::MemoryUpdate { id, targets, source, text: None, at: None },
                    current_turn,
                ));
            }
            continue;
        }
        if record.kind == BOT_ROUTINE_PROPOSAL_ENTRY_KIND {
            if let Some(proposal) = routine_proposal_of(record.data.as_ref()) {
                let decided = local_proposal_status
                    .get(&proposal.proposal_id)
                    .or_else(|| base.as_ref().and_then(|b| b.proposal_status.get(&proposal.proposal_id)));
                mapped.push((
                    LiveTranscriptEntry::RoutineProposal {
                        id,
                        proposal,
                        status: decided.map(|d| d.status).unwrap_or(BotRoutineProposalStatus::Pending),
                        routine_id: decided.and_then(|d| d.routine_id.clone()),
                        superseded_by: decided.and_then(|d| d.superseded_by.clone()),
                        at: None,
                    },
                    current_turn,
                ));
            }
            continue;
        }
        if record.kind == BOT_ROUTINE_PROPOSAL_STATUS_ENTRY_KIND {
            continue;
        }
        if record.kind == BOT_SKILL_PROPOSAL_ENTRY_KIND {
            if let Some(proposal) = record.data.as_ref().and_then(bot_skill_proposal_of) {
                let status = local_skill_status
                    .get(&proposal.proposal_id)
                    .or_else(|| base.as_ref().and_then(|b| b.skill_status.get(&proposal.proposal_id)))
                    .copied()
                    .unwrap_or(BotSkillProposalStatus::Pending);
                mapped.push((LiveTranscriptEntry::SkillProposal { id, proposal, status, at: None }, current_turn));
            }
            continue;
        }
        if record.kind == BOT_SKILL_PROPOSAL_STATUS_ENTRY_KIND {
            continue;
        }
        if record.kind == BOT_SETTINGS_CHANGE_ENTRY_KIND {
            if let Some(change) = record.data.as_ref().and_then(bot_settings_change_of) {
                let status = local_settings_status
                    .get(&change.change_id)
                    .or_else(|| base.as_ref().and_then(|b| b.settings_status.get(&change.change_id)))
                    .copied()
                    .unwrap_or(BotSettingsChangeCardStatus::Pending);
                mapped.push((LiveTranscriptEntry::SettingsChange { id, change, status, at: None }, current_turn));
            }
            continue;
        }
        if record.kind == BOT_SETTINGS_CHANGE_STATUS_ENTRY_KIND {
            continue;
        }
        if record.kind == BOT_LESSON_PROPOSAL_ENTRY_KIND || record.kind == BOT_LESSON_LEARNED_ENTRY_KIND {
            if let Some(lesson) = lesson_card_of(record.data.as_ref()) {
                let is_proposal = record.kind == BOT_LESSON_PROPOSAL_ENTRY_KIND;
                let default_status =
                    if is_proposal { BotLessonCardStatus::Pending } else { BotLessonCardStatus::Active };
                let status = local_lesson_status
                    .get(&lesson.lesson_id)
                    .or_else(|| base.as_ref().and_then(|b| b.lesson_status.get(&lesson.lesson_id)))
                    .copied()
                    .unwrap_or(default_status);
                let entry = if is_proposal {
                    LiveTranscriptEntry::LessonProposal { id, lesson, status, at: None }
                } else {
                    LiveTranscriptEntry::LessonLearned { id, lesson, status, at: None }
                };
                mapped.push((entry, None));
            }
            continue;
        }
        if record.kind == BOT_LESSON_STATUS_ENTRY_KIND {
            continue;
        }
        if record.kind == BOT_WAKE_UP_ENTRY_KIND {
            if let Some(data) = record.data.as_ref().and_then(Value::as_object)
                && let Some(wake_up_id) = data.get("wakeUpId").and_then(Value::as_str)
                && let Some(fire_at) = data.get("fireAt").and_then(Value::as_i64)
            {
                mapped.push((
                    LiveTranscriptEntry::WakeUp { id, wake_up_id: wake_up_id.to_owned(), fire_at, at: None },
                    current_turn,
                ));
            }
            continue;
        }
        if record.kind == BOT_MEMORY_TIDY_ENTRY_KIND {
            let change_id =
                record.data.as_ref().and_then(|d| d.get("changeId")).and_then(Value::as_str).map(str::to_owned);
            mapped.push((LiveTranscriptEntry::MemoryTidy { id, change_id, at: None }, None));
            continue;
        }
        if record.kind == BOT_ISSUE_ENTRY_KIND {
            if let Some(issue) =
                record.data.as_ref().and_then(|d| aiden_json::to_value(d).ok()).and_then(|v| bot_issue_of(&v, None))
            {
                let status = local_issue_status
                    .get(&issue.id)
                    .or_else(|| base.as_ref().and_then(|b| b.issue_status.get(&issue.id)))
                    .copied()
                    .or_else(|| issue.resolution.map(Into::into))
                    .unwrap_or(BotIssueCardStatus::Open);
                let at = Some(issue.created_at as i64);
                mapped.push((LiveTranscriptEntry::Issue { id, issue, status, at }, None));
            }
            continue;
        }
        if record.kind == BOT_ISSUE_STATUS_ENTRY_KIND {
            continue;
        }
        if record.kind == BOT_HANDOFF_RESULT_ENTRY_KIND {
            if let Some(result) = record.data.as_ref().and_then(bot_handoff_result_of)
                && let Some(ref tc_id) = result.tool_call_id
            {
                let count = pass2_issued
                    .get(tc_id)
                    .copied()
                    .or_else(|| base.as_ref().and_then(|b| b.issued.get(tc_id).copied()))
                    .unwrap_or(0);
                let key = format!("{count}:{tc_id}");
                let has_result = local_result_call_keys.contains(&key)
                    || base.as_ref().is_some_and(|b| b.result_call_keys.contains(&key));
                let found = local_rule_handoffs
                    .get(&key)
                    .or_else(|| base.as_ref().and_then(|b| b.rule_handoffs.get(&key)))
                    .cloned();
                let already_emitted = local_emitted_rule_handoffs.contains(&key)
                    || base.as_ref().is_some_and(|b| b.emitted_rule_handoffs.contains(&key));
                if !has_result
                    && !already_emitted
                    && let Some((win_id, win_res)) = found
                    && win_id == record.id
                {
                    if commit_to_base && let Some(b) = base.as_deref_mut() {
                        b.emitted_rule_handoffs.insert(key);
                    } else {
                        local_emitted_rule_handoffs.insert(key);
                    }
                    let row_base = format!("handoff:{tc_id}");
                    let has_row = local_handoff_row_ids.contains(&row_base)
                        || base.as_ref().is_some_and(|b| b.handoff_row_ids.contains(&row_base));
                    let row_id = if has_row { format!("{row_base}:{win_id}") } else { row_base };
                    if commit_to_base && let Some(b) = base.as_deref_mut() {
                        b.handoff_row_ids.insert(row_id.clone());
                    } else {
                        local_handoff_row_ids.insert(row_id.clone());
                    }
                    mapped.push((
                        LiveTranscriptEntry::HandoffResult {
                            id: row_id,
                            kind: win_res.kind,
                            outcome: win_res.outcome,
                            action: win_res.action,
                            note: win_res.note,
                            origin: win_res.origin,
                            at: None,
                        },
                        current_turn,
                    ));
                }
            }
            continue;
        }

        let message = record.model.first();
        if record.kind == BOT_PEER_MESSAGE_ENTRY_KIND || record.kind == BOT_PEER_INPUT_KIND {
            if record.kind == BOT_PEER_INPUT_KIND {
                turns.push(ProjectedTurn {
                    silent: false,
                    retry_text: None,
                    entry_id: Some(id.clone()),
                    is_person: false,
                });
                current_turn = Some(turns.len() - 1);
                pending_hidden = false;
                pending_routine = None;
            }
            let raw_peer = if record.kind == BOT_PEER_INPUT_KIND {
                record.data.as_ref().and_then(|d| d.get("peer"))
            } else {
                record.data.as_ref()
            };
            if let Some(raw_peer) = raw_peer
                && let Ok(peer) = parse_bot_peer_transcript_data(raw_peer)
            {
                let at = peer.at.or_else(|| message.and_then(msg_timestamp));
                mapped.push((
                    LiveTranscriptEntry::Peer {
                        id,
                        exchange_id: peer.exchange_id,
                        direction: peer.direction,
                        peer_bot_id: peer.peer_bot_id,
                        peer_name: peer.peer_name,
                        message_kind: peer.message_kind,
                        is_final: peer.is_final,
                        at,
                    },
                    current_turn,
                ));
            }
            continue;
        }
        if continues_turn(record) {
            current_turn = continue_turn(&mut turns, current_turn);
            continue;
        }
        if is_bot_input_entry_kind(&record.kind)
            && let Some(msg) = message
            && msg.get("role").and_then(Value::as_str) == Some("user")
        {
            let content = msg.get("content").unwrap_or(&Value::Null);
            let text = text_of_content(content);
            let retry_text = if pending_hidden || pending_routine.is_some() || record.kind == BOT_MESSAGE_INPUT_KIND {
                None
            } else {
                words_to_retry(record.data.as_ref(), &text)
            };
            let is_person = !pending_hidden
                && pending_routine.is_none()
                && record.kind != BOT_MESSAGE_INPUT_KIND
                && record.kind != BOT_ROUTINE_INPUT_KIND;
            turns.push(ProjectedTurn { silent: false, retry_text, entry_id: Some(id.clone()), is_person });
            current_turn = Some(turns.len() - 1);
            let at = msg_timestamp(msg);
            if record.kind == BOT_MESSAGE_INPUT_KIND {
                pending_routine = None;
                pending_hidden = false;
                if let Some((kind, bot_id, bot_name, clean_text)) = bot_message_input_of(record.data.as_ref()) {
                    mapped.push((
                        LiveTranscriptEntry::BotMessage { id, kind, bot_id, bot_name, text: clean_text, at },
                        current_turn,
                    ));
                }
                continue;
            }
            if pending_hidden {
                pending_hidden = false;
                pending_routine = None;
                continue;
            }
            if let Some(label) = pending_routine.take() {
                mapped.push((LiveTranscriptEntry::Routine { id, label, text, at }, current_turn));
                continue;
            }
            let image_count = image_count_of_content(content);
            mapped.push((LiveTranscriptEntry::User { id, text, image_count, at }, current_turn));
            continue;
        }
        if record.kind == ASSISTANT_ENTRY_KIND
            && let Some(msg) = message
            && msg.get("role").and_then(Value::as_str) == Some("assistant")
        {
            let parts = msg.get("content").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
            let at = msg_timestamp(msg);
            let mut tool_calls = Vec::new();
            for part in parts {
                if part.get("type").and_then(Value::as_str) != Some("toolCall") {
                    continue;
                }
                let call_id = part.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
                let call_name = part.get("name").and_then(Value::as_str).unwrap_or("").to_owned();
                let args = part.get("arguments").unwrap_or(&Value::Null);
                let next_count = if commit_to_base && let Some(b) = base.as_deref_mut() {
                    let e = b.issued.entry(call_id.clone()).or_insert(0);
                    *e += 1;
                    *e
                } else {
                    let prev = pass2_issued
                        .get(&call_id)
                        .copied()
                        .or_else(|| base.as_ref().and_then(|b| b.issued.get(&call_id).copied()))
                        .unwrap_or(0);
                    pass2_issued.insert(call_id.clone(), prev + 1);
                    prev + 1
                };
                let _ = next_count;
                if matches!(call_name.as_str(), "write_file" | "edit_file")
                    && args.get("location").is_none_or(Value::is_null)
                {
                    if commit_to_base && let Some(b) = base.as_deref_mut() {
                        b.home_file_calls.insert(call_id.clone());
                    } else {
                        local_home_file_calls.insert(call_id.clone());
                    }
                }
                if let Some(ts) = at {
                    if commit_to_base && let Some(b) = base.as_deref_mut() {
                        b.call_started_at.insert(call_id.clone(), ts);
                    } else {
                        local_call_started_at.insert(call_id.clone(), ts);
                    }
                }
                if call_name == MEMORY_TOOL_NAME {
                    let mem_text = memory_text_of(args);
                    if commit_to_base && let Some(b) = base.as_deref_mut() {
                        b.memory_call_text.insert(call_id.clone(), mem_text);
                    } else {
                        local_memory_call_text.insert(call_id.clone(), mem_text);
                    }
                }
                let step = bot_step_descriptor(&call_name, args);
                tool_calls.push(BotTranscriptToolCall {
                    id: call_id,
                    name: call_name,
                    kind: step.kind,
                    label: step.label,
                    detail: step.detail,
                    app: step.app,
                });
            }
            let stop_reason = normalize_stop_reason(msg.get("stopReason").and_then(Value::as_str));
            let text = text_of_content(msg.get("content").unwrap_or(&Value::Null));
            let error_message = msg.get("errorMessage").and_then(Value::as_str).map(str::to_owned);
            if stop_reason == "error" {
                if !text.trim().is_empty() || !tool_calls.is_empty() {
                    mapped.push((
                        LiveTranscriptEntry::Assistant {
                            id: id.clone(),
                            text,
                            tool_calls,
                            stop_reason,
                            error_message: None,
                            at,
                        },
                        current_turn,
                    ));
                }
                let retry_text = current_turn.and_then(|ti| turns[ti].retry_text.clone());
                mapped.push((
                    LiveTranscriptEntry::FailedTurn { id: bot_failed_turn_id(&id), retry_text, error_message, at },
                    current_turn,
                ));
                continue;
            }
            let entry = LiveTranscriptEntry::Assistant { id, text, tool_calls, stop_reason, error_message, at };
            if entry.is_silent_answer()
                && let Some(ti) = current_turn
            {
                turns[ti].silent = true;
            }
            mapped.push((entry, current_turn));
            continue;
        }
        if record.kind == TOOL_RESULT_ENTRY_KIND
            && let Some(msg) = message
            && msg.get("role").and_then(Value::as_str) == Some("toolResult")
        {
            let tool_call_id = msg.get("toolCallId").and_then(Value::as_str).unwrap_or("").to_owned();
            let tool_name = msg.get("toolName").and_then(Value::as_str).unwrap_or("").to_owned();
            let is_error = msg.get("isError").and_then(Value::as_bool).unwrap_or(false);
            let details = msg.get("details").or_else(|| record.data.as_ref().and_then(|d| d.get("details")));
            let at = msg_timestamp(msg);
            if tool_name == aiden_composer_core::ask_user_question::ASK_USER_QUESTION_TOOL_NAME
                && !is_error
                && let Some(answer_text) = bot_question_answer_text(details)
            {
                mapped.push((LiveTranscriptEntry::QuestionAnswer { id, text: answer_text, at }, current_turn));
                continue;
            }
            if (tool_name == BOT_HANDOFF_TOOL_NAME || tool_name == BOT_SIGN_IN_TOOL_NAME)
                && !is_error
                && let Some(handoff) = details.and_then(bot_handoff_result_of)
            {
                let row_base = format!("handoff:{tool_call_id}");
                let has_row = local_handoff_row_ids.contains(&row_base)
                    || base.as_ref().is_some_and(|b| b.handoff_row_ids.contains(&row_base));
                let row_id = if has_row { format!("{row_base}:{id}") } else { row_base };
                if commit_to_base && let Some(b) = base.as_deref_mut() {
                    b.handoff_row_ids.insert(row_id.clone());
                } else {
                    local_handoff_row_ids.insert(row_id.clone());
                }
                mapped.push((
                    LiveTranscriptEntry::HandoffResult {
                        id: row_id,
                        kind: handoff.kind,
                        outcome: handoff.outcome,
                        action: handoff.action,
                        note: handoff.note,
                        origin: handoff.origin,
                        at,
                    },
                    current_turn,
                ));
                continue;
            }
            let started_at = local_call_started_at
                .get(&tool_call_id)
                .copied()
                .or_else(|| base.as_ref().and_then(|b| b.call_started_at.get(&tool_call_id).copied()));
            let duration_ms = match (started_at, at) {
                (Some(s), Some(a)) => Some((a - s).max(0)),
                _ => None,
            };
            let status = tool_result_status(record, is_error);
            mapped.push((
                LiveTranscriptEntry::ToolResult {
                    id: id.clone(),
                    tool_call_id: tool_call_id.clone(),
                    tool_name: tool_name.clone(),
                    is_error,
                    status,
                    duration_ms,
                    at,
                },
                current_turn,
            ));

            // Rule handoff right after its blocked tool result.
            let count = pass2_issued
                .get(&tool_call_id)
                .copied()
                .or_else(|| base.as_ref().and_then(|b| b.issued.get(&tool_call_id).copied()))
                .unwrap_or(0);
            let key = format!("{count}:{tool_call_id}");
            let already_emitted = local_emitted_rule_handoffs.contains(&key)
                || base.as_ref().is_some_and(|b| b.emitted_rule_handoffs.contains(&key));
            let found_rule = local_rule_handoffs
                .get(&key)
                .or_else(|| base.as_ref().and_then(|b| b.rule_handoffs.get(&key)))
                .cloned();
            if !already_emitted && let Some((win_id, win_res)) = found_rule {
                if commit_to_base && let Some(b) = base.as_deref_mut() {
                    b.emitted_rule_handoffs.insert(key);
                } else {
                    local_emitted_rule_handoffs.insert(key);
                }
                let row_base = format!("handoff:{tool_call_id}");
                let has_row = local_handoff_row_ids.contains(&row_base)
                    || base.as_ref().is_some_and(|b| b.handoff_row_ids.contains(&row_base));
                let row_id = if has_row { format!("{row_base}:{win_id}") } else { row_base };
                if commit_to_base && let Some(b) = base.as_deref_mut() {
                    b.handoff_row_ids.insert(row_id.clone());
                } else {
                    local_handoff_row_ids.insert(row_id.clone());
                }
                mapped.push((
                    LiveTranscriptEntry::HandoffResult {
                        id: row_id,
                        kind: win_res.kind,
                        outcome: win_res.outcome,
                        action: win_res.action,
                        note: win_res.note,
                        origin: win_res.origin,
                        at,
                    },
                    current_turn,
                ));
            }

            // Confirmed home file chip.
            let is_home_file = local_home_file_calls.contains(&tool_call_id)
                || base.as_ref().is_some_and(|b| b.home_file_calls.contains(&tool_call_id));
            if !is_error
                && is_home_file
                && let Some((path, operation)) = parse_produced_file(details, &tool_name)
            {
                mapped
                    .push((LiveTranscriptEntry::File { id: format!("{id}:file"), path, operation, at }, current_turn));
            }

            // In-turn memory save.
            if tool_name == MEMORY_TOOL_NAME
                && !is_error
                && let Some(targets) = memory_save_of(details)
            {
                let text = local_memory_call_text
                    .get(&tool_call_id)
                    .or_else(|| base.as_ref().and_then(|b| b.memory_call_text.get(&tool_call_id)))
                    .filter(|s| !s.is_empty())
                    .cloned();
                mapped.push((
                    LiveTranscriptEntry::MemoryUpdate {
                        id: format!("{id}:memory"),
                        targets,
                        source: "turn".to_owned(),
                        text,
                        at,
                    },
                    current_turn,
                ));
            }
        }
    }

    let tail: Vec<Arc<LiveTranscriptEntry>> = mapped
        .into_iter()
        .filter(|(entry, owner)| {
            let hidden_by_silent = owner.is_some_and(|ti| turns[ti].silent) && !entry.outlives_silent_turn();
            !hidden_by_silent && !entry.is_silent_answer()
        })
        .map(|(entry, _)| Arc::new(entry))
        .collect();

    if commit_to_base && let Some(b) = base {
        b.pending_routine = pending_routine;
        b.pending_hidden = pending_hidden;
        for entry in &tail {
            let idx = b.prefix_entries.len();
            b.prefix_entries.push(Arc::clone(entry));
            b.index_settled_card(entry, idx);
        }
        b.raw_prefix.extend_from_slice(&entries[start_index..end_index]);
    }

    (tail, revised_prefix)
}

/// Project committed durable entries into `Arc<LiveTranscriptEntry>` items with optional active-turn checkpointing.
pub fn project_bot_transcript_full_arc(
    entries: &[EntryRecord],
    checkpoint: Option<&mut BotTranscriptCheckpoint>,
) -> Vec<Arc<LiveTranscriptEntry>> {
    let Some(cp) = checkpoint else {
        return project_range(entries, 0, entries.len(), None, false).0;
    };
    if !has_same_raw_prefix(entries, &cp.raw_prefix) {
        cp.reset();
    }
    let boundary =
        crate::bot_proactive_tools::adjust_boundary_for_silent_notices(entries, find_active_turn_boundary(entries));
    if boundary < cp.raw_prefix.len() || tail_references_prefix_call(entries, cp.raw_prefix.len(), cp) {
        cp.reset();
    }
    if boundary > cp.raw_prefix.len() {
        let from = cp.raw_prefix.len();
        let _ = project_range(entries, from, boundary, Some(cp), true);
    }
    if boundary == entries.len() {
        return cp.prefix_entries.clone();
    }
    let (tail, revised_prefix) = project_range(entries, boundary, entries.len(), Some(cp), false);
    let prefix = revised_prefix.unwrap_or_else(|| cp.prefix_entries.clone());
    if prefix.is_empty() {
        return tail;
    }
    if tail.is_empty() {
        return prefix;
    }
    let mut out = Vec::with_capacity(prefix.len() + tail.len());
    out.extend(prefix);
    out.extend(tail);
    out
}

/// Project committed durable entries into full [`LiveTranscriptEntry`] items (`projectBotTranscript`).
pub fn project_bot_transcript_full(
    entries: &[EntryRecord],
    checkpoint: Option<&mut BotTranscriptCheckpoint>,
) -> Vec<LiveTranscriptEntry> {
    project_bot_transcript_full_arc(entries, checkpoint).into_iter().map(|e| (*e).clone()).collect()
}

// =========================================================================
// Live activity, partial text, run starts, queued inputs & classifier
// =========================================================================

/// Status-line word for a [`BotActivityPhase`] (`botPhaseWord`).
pub fn bot_phase_word(phase: BotActivityPhase, app: Option<&str>) -> String {
    if phase == BotActivityPhase::App
        && let Some(a) = app
    {
        return format!("Using {a}");
    }
    match phase {
        BotActivityPhase::Preparing => "Getting ready",
        BotActivityPhase::Thinking => "Thinking",
        BotActivityPhase::Reading => "Reading",
        BotActivityPhase::Photo => "Looking at your photo",
        BotActivityPhase::Searching => "Searching the web",
        BotActivityPhase::Command => "Running a command",
        BotActivityPhase::Editing => "Editing files",
        BotActivityPhase::App => "Using an app",
        BotActivityPhase::Helper => "Asking a helper",
        BotActivityPhase::Computer => "Using your Mac",
        BotActivityPhase::Remembering => "Remembering",
        BotActivityPhase::Routine => "Setting up a routine",
        BotActivityPhase::Working => "Working",
        BotActivityPhase::Writing => "Writing",
        BotActivityPhase::Waiting => "Waiting for you",
        BotActivityPhase::Tidying => "Tidying up its notes",
        BotActivityPhase::Stopping => "Stopping",
        BotActivityPhase::Resuming => "Picking up where it left off",
        BotActivityPhase::Reconnecting => "Reconnecting to your computer",
    }
    .to_owned()
}

/// In-flight reply text from `pi.live`, or `None` (`livePartialText`).
/// A reply heading for `[SILENT]` is never shown.
pub fn live_partial_text(docs: &HashMap<String, Value>) -> Option<String> {
    let content = docs.get("pi.live")?.get("generation")?.get("message")?.get("content")?;
    if !content.is_array() {
        return None;
    }
    let text = text_of_content(content);
    let trimmed = text.trim();
    if trimmed.is_empty() || BOT_ROUTINE_SILENT_TOKEN.starts_with(trimmed) {
        return None;
    }
    Some(text)
}

/// The turn's identity from `pi.live.run.inputs[0]`, or `None` when no run (`liveRunKey`).
pub fn live_run_key(docs: &HashMap<String, Value>) -> Option<String> {
    let run = docs.get("pi.live")?.get("run")?;
    if run.is_null() {
        return None;
    }
    let first = run.get("inputs").and_then(Value::as_array).and_then(|arr| arr.first());
    Some(match first {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(other) => other.to_string(),
        None => "undefined".to_owned(),
    })
}

fn live_run_active(docs: &HashMap<String, Value>) -> bool {
    docs.get("pi.live").and_then(|l| l.get("run")).is_some_and(|r| !r.is_null())
}

/// Shared run start times across surfaces (`BotRunStarts`).
#[derive(Clone, Default)]
pub struct BotRunStarts {
    runs: Arc<Mutex<HashMap<String, (Option<String>, i64)>>>,
}

/// Construct a new [`BotRunStarts`] (`createBotRunStarts`).
pub fn create_bot_run_starts() -> BotRunStarts {
    BotRunStarts::default()
}

impl BotRunStarts {
    /// Return the start timestamp for `bot_id`'s `run_key`, recording `now()` on first sight.
    pub fn started_at(&self, bot_id: &str, run_key: Option<&str>, now: &dyn Fn() -> i64) -> i64 {
        let mut runs = self.runs.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((known_key, at)) = runs.get_mut(bot_id)
            && (known_key.as_deref() == run_key || known_key.is_none() || run_key.is_none())
        {
            if known_key.is_none() {
                *known_key = run_key.map(str::to_owned);
            }
            return *at;
        }
        let at = now();
        runs.insert(bot_id.to_owned(), (run_key.map(str::to_owned), at));
        at
    }

    /// Clear `bot_id`'s recorded run start so the next run starts afresh.
    pub fn ended(&self, bot_id: &str) {
        self.runs.lock().unwrap_or_else(|e| e.into_inner()).remove(bot_id);
    }
}

/// Step behind the current live activity phase (`BotLiveActivityStep`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotLiveActivityStep {
    pub kind: BotToolPhase,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// What a Bot in a running turn is doing now (`BotLiveActivity`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotLiveActivity {
    pub phase: BotActivityPhase,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    pub started_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<BotLiveActivityStep>,
}

/// Inputs to [`live_bot_activity`] (`BotLiveActivityInput`).
#[derive(Debug, Clone)]
pub struct BotLiveActivityInput<'a> {
    pub entries: &'a [EntryRecord],
    pub docs: &'a HashMap<String, Value>,
    pub waiting: bool,
    pub stopping: bool,
    pub resuming: bool,
    pub resumed_from: Option<&'a str>,
    pub started_at: i64,
}

fn input_answered(entries: &[EntryRecord]) -> bool {
    for entry in entries.iter().rev() {
        if entry.kind == ASSISTANT_ENTRY_KIND {
            return true;
        }
        if is_bot_input_entry_kind(&entry.kind) {
            return false;
        }
    }
    false
}

fn call_arguments<'a>(entries: &'a [EntryRecord], call_id: &str) -> &'a Value {
    static NULL: Value = Value::Null;
    for entry in entries.iter().rev() {
        let Some(msg) = entry.model.first() else {
            continue;
        };
        if msg.get("role").and_then(Value::as_str) != Some("assistant") {
            continue;
        }
        if let Some(parts) = msg.get("content").and_then(Value::as_array) {
            for part in parts {
                if part.get("type").and_then(Value::as_str) == Some("toolCall")
                    && part.get("id").and_then(Value::as_str) == Some(call_id)
                {
                    return part.get("arguments").unwrap_or(&NULL);
                }
            }
        }
    }
    &NULL
}

fn pick_active_tool_slot(tools: &[Value]) -> Option<(String, String)> {
    for slot in tools.iter().rev() {
        if slot.get("status").and_then(Value::as_str) == Some("running") {
            let call_id = slot.get("callId").and_then(Value::as_str)?.to_owned();
            let name = slot.get("name").and_then(Value::as_str)?.to_owned();
            return Some((call_id, name));
        }
    }
    for slot in tools {
        if slot.get("status").and_then(Value::as_str) == Some("pending") {
            let call_id = slot.get("callId").and_then(Value::as_str)?.to_owned();
            let name = slot.get("name").and_then(Value::as_str)?.to_owned();
            return Some((call_id, name));
        }
    }
    None
}

/// Compute the live activity of a running turn from `pi.live` (`liveBotActivity`).
pub fn live_bot_activity(input: &BotLiveActivityInput<'_>) -> Option<BotLiveActivity> {
    let live = input.docs.get("pi.live")?;
    if live.get("run").is_none_or(Value::is_null) {
        return None;
    }
    let at = |phase: BotActivityPhase| BotLiveActivity { phase, app: None, started_at: input.started_at, step: None };
    if input.stopping {
        return Some(at(BotActivityPhase::Stopping));
    }
    if input.waiting {
        return Some(at(BotActivityPhase::Waiting));
    }
    if input.resuming
        && let Some(rf) = input.resumed_from
        && serde_json::to_string(live).ok().as_deref() == Some(rf)
    {
        return Some(at(BotActivityPhase::Resuming));
    }
    if live
        .get("compactions")
        .and_then(Value::as_array)
        .is_some_and(|arr| arr.iter().any(|c| c.get("blocking").and_then(Value::as_bool) == Some(true)))
    {
        return Some(at(BotActivityPhase::Tidying));
    }
    if let Some(tools) = live.get("tools").and_then(Value::as_array)
        && let Some((call_id, tool_name)) = pick_active_tool_slot(tools)
    {
        let step = bot_step_descriptor(&tool_name, call_arguments(input.entries, &call_id));
        let phase = step.kind.as_activity_phase();
        let label = bot_phase_word(phase, step.app.as_deref());
        return Some(BotLiveActivity {
            phase,
            app: step.app,
            started_at: input.started_at,
            step: Some(BotLiveActivityStep { kind: step.kind, label, detail: step.detail }),
        });
    }
    let content = live.get("generation").and_then(|g| g.get("message")).and_then(|m| m.get("content"));
    if let Some(c) = content
        && c.is_array()
        && !text_of_content(c).trim().is_empty()
    {
        return Some(at(BotActivityPhase::Writing));
    }
    if input.resuming {
        return Some(at(BotActivityPhase::Resuming));
    }
    if content.and_then(Value::as_array).is_some_and(|arr| !arr.is_empty()) {
        return Some(at(BotActivityPhase::Thinking));
    }
    Some(at(if input_answered(input.entries) { BotActivityPhase::Thinking } else { BotActivityPhase::Preparing }))
}

/// Queued message waiting for a running turn (`BotQueuedMessage`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotQueuedMessage {
    pub submission_id: String,
    pub mode: String,
    pub text: String,
    pub image_count: usize,
}

fn inbox_item_id(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// Submission ids of inputs (not passive writes) waiting in `pi.inbox` (`liveQueuedInputIds`).
pub fn live_queued_input_ids(docs: &HashMap<String, Value>) -> Vec<String> {
    let Some(items) = docs.get("pi.inbox").and_then(|i| i.get("items")).and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut ids = Vec::new();
    for item in items {
        let mode = item.get("mode").and_then(Value::as_str);
        if !matches!(mode, Some("steer" | "followUp")) {
            continue;
        }
        if let Some(id) = item.get("id").and_then(inbox_item_id) {
            ids.push(id);
        }
    }
    ids
}

/// Inputs waiting in `pi.inbox` that belong to the person (`liveQueuedMessages`).
pub fn live_queued_messages(docs: &HashMap<String, Value>, personal: &HashSet<String>) -> Vec<BotQueuedMessage> {
    let Some(items) = docs.get("pi.inbox").and_then(|i| i.get("items")).and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut queued = Vec::new();
    for item in items {
        let Some(mode @ ("steer" | "followUp")) = item.get("mode").and_then(Value::as_str) else {
            continue;
        };
        let Some(submission_id) = item.get("id").and_then(inbox_item_id) else {
            continue;
        };
        let Some(content) = item.get("content") else {
            continue;
        };
        if content.is_null() || !personal.contains(&submission_id) {
            continue;
        }
        queued.push(BotQueuedMessage {
            submission_id,
            mode: mode.to_owned(),
            text: text_of_content(content),
            image_count: image_count_of_content(content),
        });
    }
    queued
}

/// Boxed future helper.
pub type LiveBoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// Timer handle for cancelling a scheduled retry.
pub type CancelTimerFn = Box<dyn FnOnce() + Send + Sync>;

/// Custom timer scheduler `(delay_ms, callback) -> cancel_fn` for [`QueuedInputClassifierDeps`].
pub type ClassifierTimerFn = Arc<dyn Fn(u64, Box<dyn FnOnce() + Send + 'static>) -> CancelTimerFn + Send + Sync>;

/// Dependencies for [`create_queued_input_classifier`] (`QueuedInputClassifierDeps`).
pub struct QueuedInputClassifierDeps {
    pub classify: Arc<dyn Fn(Vec<String>) -> LiveBoxFuture<Result<HashMap<String, bool>, String>> + Send + Sync>,
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
    pub retry_ms: i64,
    pub report: Arc<dyn Fn(String) + Send + Sync>,
    pub retry: Arc<dyn Fn() + Send + Sync>,
    /// Optional custom timer for deterministic testing of early timer firings.
    pub set_timer: Option<ClassifierTimerFn>,
}

struct ClassifierInner {
    kinds: HashMap<String, bool>,
    failing: bool,
    not_before: i64,
    cancel_timer: Option<CancelTimerFn>,
    closed: bool,
}

/// Fail-closed, retry-throttled classifier of queued inbox inputs (`QueuedInputClassifier`).
#[derive(Clone)]
pub struct QueuedInputClassifier {
    deps: Arc<QueuedInputClassifierDeps>,
    inner: Arc<Mutex<ClassifierInner>>,
}

/// Construct a [`QueuedInputClassifier`] (`createQueuedInputClassifier`).
pub fn create_queued_input_classifier(deps: QueuedInputClassifierDeps) -> QueuedInputClassifier {
    QueuedInputClassifier {
        deps: Arc::new(deps),
        inner: Arc::new(Mutex::new(ClassifierInner {
            kinds: HashMap::new(),
            failing: false,
            not_before: 0,
            cancel_timer: None,
            closed: false,
        })),
    }
}

impl QueuedInputClassifier {
    fn arm_timer(&self, delay_ms: u64) {
        let this = self.clone();
        let cb: Box<dyn FnOnce() + Send + 'static> = Box::new(move || {
            let remaining = {
                let mut inner = this.inner.lock().unwrap_or_else(|e| e.into_inner());
                inner.cancel_timer = None;
                if inner.closed {
                    return;
                }
                inner.not_before - (this.deps.now)()
            };
            if remaining > 0 {
                this.arm_timer(remaining as u64);
                return;
            }
            (this.deps.retry)();
        });
        let cancel: CancelTimerFn = if let Some(ref custom) = self.deps.set_timer {
            custom(delay_ms, cb)
        } else {
            let handle = tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
                cb();
            });
            Box::new(move || handle.abort())
        };
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.closed {
            drop(inner);
            cancel();
        } else {
            inner.cancel_timer = Some(cancel);
        }
    }

    fn schedule_retry(&self) {
        let delay = {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.cancel_timer.is_some() || inner.closed {
                return;
            }
            (inner.not_before - (self.deps.now)()).max(0) as u64
        };
        self.arm_timer(delay);
    }

    /// Return the subset of queued input ids known to belong to the person.
    pub async fn personal(&self, docs: &HashMap<String, Value>) -> HashSet<String> {
        let ids = live_queued_input_ids(docs);
        let id_set: HashSet<&str> = ids.iter().map(String::as_str).collect();
        let (unknown, can_query) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.kinds.retain(|k, _| id_set.contains(k.as_str()));
            let unknown: Vec<String> = ids.iter().filter(|id| !inner.kinds.contains_key(*id)).cloned().collect();
            let can_query = !unknown.is_empty() && (self.deps.now)() >= inner.not_before;
            (unknown, can_query)
        };

        if can_query {
            match (self.deps.classify)(unknown.clone()).await {
                Ok(answers) => {
                    let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                    for id in &unknown {
                        if let Some(&quiet) = answers.get(id) {
                            inner.kinds.insert(id.clone(), quiet);
                        }
                    }
                    inner.failing = false;
                }
                Err(err) => {
                    let should_report = {
                        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                        let first = !inner.failing;
                        inner.failing = true;
                        first
                    };
                    if should_report {
                        (self.deps.report)(err);
                    }
                }
            }
            let still_unknown = {
                let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                let missing = unknown.iter().any(|id| !inner.kinds.contains_key(id));
                if missing {
                    inner.not_before = (self.deps.now)() + self.deps.retry_ms;
                }
                missing
            };
            if still_unknown {
                self.schedule_retry();
            }
        } else if !unknown.is_empty() {
            self.schedule_retry();
        }

        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        ids.into_iter().filter(|id| inner.kinds.get(id) == Some(&false)).collect()
    }

    /// Cancel any pending retry timer.
    pub fn close(&self) {
        let cancel = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.closed = true;
            inner.cancel_timer.take()
        };
        if let Some(c) = cancel {
            c();
        }
    }
}

// =========================================================================
// Turn intents (`main/services/bot-runtime/bot-turn-intents.ts`)
// =========================================================================

/// Stop / Resume intent announced across surfaces (`BotTurnIntent`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BotTurnIntent {
    Stopping,
    StopCancelled,
    Resuming,
}

impl BotTurnIntent {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stopping => "stopping",
            Self::StopCancelled => "stopCancelled",
            Self::Resuming => "resuming",
        }
    }
}

/// Shared Stop/Resume intent bus (`BotTurnIntents`).
#[derive(Clone, Default)]
pub struct BotTurnIntents {
    listeners: Arc<Mutex<Vec<(u64, Arc<dyn Fn(&str, BotTurnIntent) -> Result<(), String> + Send + Sync>)>>>,
    next_id: Arc<AtomicU64>,
    on_error: Option<Arc<dyn Fn(&str, BotTurnIntent, String) + Send + Sync>>,
}

/// Construct a [`BotTurnIntents`] bus (`createBotTurnIntents`).
pub fn create_bot_turn_intents(
    on_error: Option<Arc<dyn Fn(&str, BotTurnIntent, String) + Send + Sync>>,
) -> BotTurnIntents {
    BotTurnIntents { listeners: Arc::new(Mutex::new(Vec::new())), next_id: Arc::new(AtomicU64::new(1)), on_error }
}

impl BotTurnIntents {
    /// Announce an intent synchronously and in registration order.
    pub fn announce(&self, bot_id: &str, intent: BotTurnIntent) {
        let snapshot: Vec<_> =
            self.listeners.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|(_, cb)| Arc::clone(cb)).collect();
        for listener in snapshot {
            if let Err(err) = listener(bot_id, intent)
                && let Some(ref on_error) = self.on_error
            {
                on_error(bot_id, intent, err);
            }
        }
    }

    /// Register a listener; returns an unwire closure.
    pub fn on_intent(
        &self,
        listener: Arc<dyn Fn(&str, BotTurnIntent) -> Result<(), String> + Send + Sync>,
    ) -> Box<dyn FnOnce() + Send + Sync> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        self.listeners.lock().unwrap_or_else(|e| e.into_inner()).push((id, listener));
        let listeners = Arc::clone(&self.listeners);
        Box::new(move || {
            listeners.lock().unwrap_or_else(|e| e.into_inner()).retain(|(k, _)| *k != id);
        })
    }
}

/// Announce `Stopping`, execute `stop`, and announce `StopCancelled` on error (`stopWithIntents`).
pub async fn stop_with_intents<T, E, F, Fut>(intents: &BotTurnIntents, bot_id: &str, stop: F) -> Result<T, E>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<T, E>>,
{
    intents.announce(bot_id, BotTurnIntent::Stopping);
    match stop().await {
        Ok(val) => Ok(val),
        Err(err) => {
            intents.announce(bot_id, BotTurnIntent::StopCancelled);
            Err(err)
        }
    }
}

/// Target for [`wire_bot_live_turn_intents`].
pub trait BotTurnIntentTarget: Send + Sync {
    fn notify_stopping(&self, bot_id: &str);
    fn cancel_stopping(&self, bot_id: &str);
    fn notify_resuming(&self, bot_id: &str);
}

/// Connect `intents` to a projection target; returns an unwire closure (`wireBotLiveTurnIntents`).
pub fn wire_bot_live_turn_intents(
    intents: &BotTurnIntents,
    target: Arc<dyn Fn() -> Arc<dyn BotTurnIntentTarget> + Send + Sync>,
) -> Box<dyn FnOnce() + Send + Sync> {
    intents.on_intent(Arc::new(move |bot_id, intent| {
        let proj = target();
        match intent {
            BotTurnIntent::Stopping => proj.notify_stopping(bot_id),
            BotTurnIntent::StopCancelled => proj.cancel_stopping(bot_id),
            BotTurnIntent::Resuming => proj.notify_resuming(bot_id),
        }
        Ok(())
    }))
}

// =========================================================================
// Async Session-Backed Live Projection (`createBotLiveProjection`)
// =========================================================================

/// Extended session state for the live projection, including `Unavailable`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BotLiveSessionState {
    Idle,
    NeedsModel,
    ModelError {
        message: String,
    },
    Running {
        #[serde(rename = "submissionId")]
        submission_id: String,
    },
    Interrupted {
        #[serde(rename = "submissionId")]
        submission_id: String,
    },
    Paused {
        since: i64,
        by: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        interrupted: Option<String>,
    },
    Unavailable {
        reason: String,
    },
}

impl BotLiveSessionState {
    pub fn kind_str(&self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::NeedsModel => "needs_model",
            Self::ModelError { .. } => "model_error",
            Self::Running { .. } => "running",
            Self::Interrupted { .. } => "interrupted",
            Self::Paused { .. } => "paused",
            Self::Unavailable { .. } => "unavailable",
        }
    }

    pub fn is_running(&self) -> bool {
        matches!(self, Self::Running { .. })
    }

    pub fn is_unavailable(&self) -> bool {
        matches!(self, Self::Unavailable { .. })
    }
}

impl From<BotSessionState> for BotLiveSessionState {
    fn from(state: BotSessionState) -> Self {
        match state {
            BotSessionState::Idle => Self::Idle,
            BotSessionState::NeedsModel => Self::NeedsModel,
            BotSessionState::ModelError { message } => Self::ModelError { message },
            BotSessionState::Running { submission_id } => Self::Running { submission_id },
            BotSessionState::Interrupted { submission_id } => Self::Interrupted { submission_id },
            BotSessionState::Paused { since, by, interrupted } => Self::Paused { since, by, interrupted },
        }
    }
}

/// Full live snapshot delivered on subscribe and on snapshot events (`BotLiveSnapshot`).
#[derive(Debug, Clone, PartialEq)]
pub struct BotLiveSnapshot {
    pub bot_id: String,
    pub epoch: String,
    pub seq: u64,
    pub entries: Vec<Arc<LiveTranscriptEntry>>,
    pub partial: Option<String>,
    pub state: BotLiveSessionState,
    pub question: Option<BotQuestionPrompt>,
    pub handoff: Option<BotPendingHandoff>,
    pub access_request: Option<BotPendingAccessRequest>,
    pub plan: Option<BotPlanView>,
    pub activity: Option<BotLiveActivity>,
    pub queued: Vec<BotQueuedMessage>,
}

/// Body of a [`SessionBotLiveEvent`] (`BotLiveEventBody`).
#[derive(Debug, Clone, PartialEq)]
pub enum SessionBotLiveEventBody {
    Entry { entry: Arc<LiveTranscriptEntry> },
    Partial { text: Option<String> },
    State { state: BotLiveSessionState },
    Question { question: Option<BotQuestionPrompt> },
    Handoff { handoff: Option<BotPendingHandoff> },
    AccessRequest { access_request: Option<BotPendingAccessRequest> },
    Plan { plan: Option<BotPlanView> },
    Activity { activity: Option<BotLiveActivity> },
    Queued { queued: Vec<BotQueuedMessage> },
    Snapshot { snapshot: Box<BotLiveSnapshot> },
}

/// Sequenced live event delivered to subscribers (`BotLiveEvent`).
#[derive(Debug, Clone, PartialEq)]
pub struct SessionBotLiveEvent {
    pub bot_id: String,
    pub epoch: String,
    pub seq: u64,
    pub body: SessionBotLiveEventBody,
}

/// Apply one [`SessionBotLiveEvent`] to a [`BotLiveSnapshot`] (`applyBotLiveEvent`).
/// Returns `None` on epoch mismatch or sequence gap.
pub fn apply_bot_live_event(snapshot: &BotLiveSnapshot, event: &SessionBotLiveEvent) -> Option<BotLiveSnapshot> {
    if event.bot_id != snapshot.bot_id {
        return Some(snapshot.clone());
    }
    if let SessionBotLiveEventBody::Snapshot { snapshot: next } = &event.body {
        return Some((**next).clone());
    }
    if event.epoch != snapshot.epoch {
        return None;
    }
    if event.seq <= snapshot.seq {
        return Some(snapshot.clone());
    }
    if event.seq != snapshot.seq + 1 {
        return None;
    }
    let mut next = snapshot.clone();
    next.seq = event.seq;
    match &event.body {
        SessionBotLiveEventBody::Entry { entry } => {
            next.entries.retain(|existing| existing.id() != entry.id());
            next.entries.push(Arc::clone(entry));
        }
        SessionBotLiveEventBody::Partial { text } => {
            next.partial = text.clone();
        }
        SessionBotLiveEventBody::State { state } => {
            next.state = state.clone();
        }
        SessionBotLiveEventBody::Question { question } => {
            next.question = question.clone();
        }
        SessionBotLiveEventBody::Handoff { handoff } => {
            next.handoff = handoff.clone();
        }
        SessionBotLiveEventBody::AccessRequest { access_request } => {
            next.access_request = access_request.clone();
        }
        SessionBotLiveEventBody::Plan { plan } => {
            next.plan = plan.clone();
        }
        SessionBotLiveEventBody::Activity { activity } => {
            next.activity = activity.clone();
        }
        SessionBotLiveEventBody::Queued { queued } => {
            next.queued = queued.clone();
        }
        SessionBotLiveEventBody::Snapshot { .. } => unreachable!(),
    }
    Some(next)
}

/// Sidebar summary for a Bot (`BotLiveSummary`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotLiveSummary {
    pub bot_id: String,
    pub preview: Option<String>,
    pub updated_at: Option<i64>,
    pub state: BotLiveSessionState,
    pub needs_you: bool,
    pub last_reply_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recent_reply_at: Option<Vec<i64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_turn_end: Option<BotLastTurnEnd>,
}

/// Sink receiving [`SessionBotLiveEvent`]s (`BotLiveSink`).
pub trait SessionBotLiveSink: Send + Sync {
    fn send(&self, event: SessionBotLiveEvent) -> Result<(), String>;
}

impl<F> SessionBotLiveSink for F
where
    F: Fn(SessionBotLiveEvent) -> Result<(), String> + Send + Sync,
{
    fn send(&self, event: SessionBotLiveEvent) -> Result<(), String> {
        self(event)
    }
}

/// Active conversation watch port used by [`SessionBotLiveProjection`].
pub trait LiveConversationWatch: Send + Sync {
    fn value(&self) -> ActiveConversationView;
    fn start(
        &self,
        listener: Arc<dyn Fn(ActiveConversationView) -> LiveBoxFuture<()> + Send + Sync>,
    ) -> Result<(), String>;
    fn closed(&self) -> LiveBoxFuture<WatchEnd>;
    /// Whether the conversation closed under the watch, known before [`Self::closed`] resolves.
    fn is_closed(&self) -> bool {
        false
    }
    fn stop(&self) -> LiveBoxFuture<WatchEnd>;
}

/// Conversation port used by [`SessionBotLiveProjection`].
pub trait LiveConversationPort: Send + Sync {
    fn id(&self) -> String;
    fn watch(&self) -> LiveBoxFuture<Result<Box<dyn LiveConversationWatch>, String>>;
    fn context(&self) -> LiveBoxFuture<Result<Vec<EntryRecord>, String>>;
    fn newest_entry_id(&self) -> LiveBoxFuture<Result<Option<u64>, String>>;
}

struct DurableActiveWatch {
    conversation: DurableConversation,
    watch: Arc<crate::active_transcript_watch::ActiveConversationWatch>,
    closed_notify: Arc<tokio::sync::Notify>,
    closed_flag: Arc<AtomicBool>,
    stop_notify: Arc<tokio::sync::Notify>,
}

impl LiveConversationWatch for DurableActiveWatch {
    fn is_closed(&self) -> bool {
        self.conversation.is_closed()
    }

    fn value(&self) -> ActiveConversationView {
        self.watch.value()
    }

    fn start(
        &self,
        listener: Arc<dyn Fn(ActiveConversationView) -> LiveBoxFuture<()> + Send + Sync>,
    ) -> Result<(), String> {
        if self.conversation.is_closed() {
            self.closed_flag.store(true, Ordering::SeqCst);
            self.closed_notify.notify_waiters();
            return Err("Conversation closed.".to_owned());
        }
        self.watch.start(move |frame| {
            let listener = Arc::clone(&listener);
            async move {
                listener(frame).await;
            }
        });
        let conv = self.conversation.clone();
        let closed_flag = Arc::clone(&self.closed_flag);
        let closed_notify = Arc::clone(&self.closed_notify);
        let stop_notify = Arc::clone(&self.stop_notify);
        let mut changes = conv.changes();
        tokio::spawn(async move {
            // Closing announces itself on the change channel.
            while !conv.is_closed() {
                tokio::select! {
                    () = stop_notify.notified() => return,
                    change = changes.recv() => {
                        if matches!(change, Err(tokio::sync::broadcast::error::RecvError::Closed)) {
                            break;
                        }
                    }
                }
            }
            closed_flag.store(true, Ordering::SeqCst);
            closed_notify.notify_waiters();
        });
        Ok(())
    }

    fn closed(&self) -> LiveBoxFuture<WatchEnd> {
        let closed_flag = Arc::clone(&self.closed_flag);
        let closed_notify = Arc::clone(&self.closed_notify);
        Box::pin(async move {
            loop {
                let notified = closed_notify.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if closed_flag.load(Ordering::SeqCst) {
                    return WatchEnd::Closed;
                }
                notified.await;
            }
        })
    }

    fn stop(&self) -> LiveBoxFuture<WatchEnd> {
        let watch = Arc::clone(&self.watch);
        let stop_notify = Arc::clone(&self.stop_notify);
        let closed_flag = Arc::clone(&self.closed_flag);
        let closed_notify = Arc::clone(&self.closed_notify);
        Box::pin(async move {
            stop_notify.notify_one();
            closed_flag.store(true, Ordering::SeqCst);
            closed_notify.notify_waiters();
            watch.stop().await
        })
    }
}

impl LiveConversationPort for DurableConversation {
    fn id(&self) -> String {
        DurableConversation::id(self).to_owned()
    }

    fn watch(&self) -> LiveBoxFuture<Result<Box<dyn LiveConversationWatch>, String>> {
        let conv = self.clone();
        Box::pin(async move {
            let watch = watch_active_conversation(conv.clone()).await.map_err(|e| e.to_string())?;
            Ok(Box::new(DurableActiveWatch {
                conversation: conv,
                watch: Arc::new(watch),
                closed_notify: Arc::new(tokio::sync::Notify::new()),
                closed_flag: Arc::new(AtomicBool::new(false)),
                stop_notify: Arc::new(tokio::sync::Notify::new()),
            }) as Box<dyn LiveConversationWatch>)
        })
    }

    fn context(&self) -> LiveBoxFuture<Result<Vec<EntryRecord>, String>> {
        let conv = self.clone();
        Box::pin(async move { conv.context(None).map(|c| c.entries).map_err(|e| e.to_string()) })
    }

    fn newest_entry_id(&self) -> LiveBoxFuture<Result<Option<u64>, String>> {
        let conv = self.clone();
        Box::pin(async move {
            conv.entries(EntryScanOrder::Descending, 1, None)
                .map(|page| page.items.first().map(|e| e.id))
                .map_err(|e| e.to_string())
        })
    }
}

/// Dependencies for [`create_session_live_projection`] (`BotLiveProjectionDeps`).
pub struct SessionLiveProjectionDeps {
    pub conversation: Arc<dyn Fn(String) -> LiveBoxFuture<Result<Arc<dyn LiveConversationPort>, String>> + Send + Sync>,
    pub state: Arc<dyn Fn(String) -> LiveBoxFuture<Result<BotLiveSessionState, String>> + Send + Sync>,
    pub question: Option<Arc<dyn Fn(&str) -> Option<BotQuestionPrompt> + Send + Sync>>,
    pub handoff: Option<Arc<dyn Fn(&str) -> Option<BotPendingHandoff> + Send + Sync>>,
    pub access_request: Option<Arc<dyn Fn(&str) -> Option<BotPendingAccessRequest> + Send + Sync>>,
    pub plan: Option<Arc<dyn Fn(String) -> LiveBoxFuture<Option<BotPlanView>> + Send + Sync>>,
    pub quiet_inputs:
        Arc<dyn Fn(String, Vec<String>) -> LiveBoxFuture<Result<HashMap<String, bool>, String>> + Send + Sync>,
    pub approval_pending: Option<Arc<dyn Fn(&str) -> bool + Send + Sync>>,
    pub issue_pending: Option<Arc<dyn Fn(String) -> LiveBoxFuture<bool> + Send + Sync>>,
    pub now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
    pub run_starts: Option<BotRunStarts>,
    pub connect_card_status: Option<
        Arc<dyn Fn(String, BotConnectCardEntry) -> LiveBoxFuture<Result<BotConnectCardStatus, String>> + Send + Sync>,
    >,
    pub schedule: Option<Arc<dyn Fn(Box<dyn FnOnce() + Send + 'static>) + Send + Sync>>,
    pub max_pending: Option<usize>,
    pub classify_retry_ms: Option<i64>,
    pub new_epoch: Option<Arc<dyn Fn() -> String + Send + Sync>>,
    pub on_run_settled: Option<Arc<dyn Fn(String, BotLiveSessionState) + Send + Sync>>,
    pub on_error: Option<Arc<dyn Fn(String, String) + Send + Sync>>,
}

/// Subscription handle returned by [`SessionBotLiveProjection::subscribe`].
pub struct BotLiveSubscription {
    pub snapshot: BotLiveSnapshot,
    unsub: Option<Box<dyn FnOnce() + Send + Sync>>,
}

impl BotLiveSubscription {
    pub fn unsubscribe(mut self) {
        if let Some(f) = self.unsub.take() {
            f();
        }
    }
}

impl Drop for BotLiveSubscription {
    fn drop(&mut self) {
        if let Some(f) = self.unsub.take() {
            f();
        }
    }
}

/// Run observation handle returned by [`SessionBotLiveProjection::observe_run`].
pub struct BotLiveRunObservation {
    pub queued: usize,
    unsub: Option<Box<dyn FnOnce() + Send + Sync>>,
}

impl BotLiveRunObservation {
    pub fn unsubscribe(mut self) {
        if let Some(f) = self.unsub.take() {
            f();
        }
    }
}

impl Drop for BotLiveRunObservation {
    fn drop(&mut self) {
        if let Some(f) = self.unsub.take() {
            f();
        }
    }
}

#[derive(Clone)]
struct CachedTranscriptSummary {
    key: String,
    preview: Option<String>,
    updated_at: Option<i64>,
    last_reply_at: Option<i64>,
    recent_reply_at: Vec<i64>,
    last_turn_end: Option<BotLastTurnEnd>,
}

struct LiveSubscriber {
    id: u64,
    sink: Arc<dyn SessionBotLiveSink>,
    pending: Vec<SessionBotLiveEvent>,
    overflowed: bool,
    scheduled: bool,
    closed: bool,
}

struct FailedOpening {
    error: String,
    reported: AtomicBool,
    settling: AtomicBool,
}

struct OpeningCell {
    notify: tokio::sync::Notify,
    result: Mutex<Option<Result<Arc<Feed>, Arc<FailedOpening>>>>,
}

type FeedWork = Box<dyn FnOnce() -> LiveBoxFuture<()> + Send>;

struct FeedState {
    epoch: String,
    seq: u64,
    entries: Vec<Arc<LiveTranscriptEntry>>,
    partial: Option<String>,
    state: BotLiveSessionState,
    question: Option<BotQuestionPrompt>,
    handoff: Option<BotPendingHandoff>,
    access_request: Option<BotPendingAccessRequest>,
    plan: Option<BotPlanView>,
    activity: Option<BotLiveActivity>,
    queued: Vec<BotQueuedMessage>,
    started_at: i64,
    stopping: bool,
    resuming: bool,
    resumed_from: Option<String>,
    frame_entries: Arc<Vec<EntryRecord>>,
    frame_docs: HashMap<String, Value>,
    projected: bool,
    transcript_checkpoint: BotTranscriptCheckpoint,
    base_entries_ref: Option<Arc<Vec<EntryRecord>>>,
    base_entries: Vec<Arc<LiveTranscriptEntry>>,
    observed_entries_ref: Option<Arc<Vec<EntryRecord>>>,
    projected_from_ref: Option<Arc<Vec<EntryRecord>>>,
    run_active: bool,
    settled: bool,
    run_key: Option<String>,
    ended: bool,
}

struct Feed {
    bot_id: String,
    classifier: QueuedInputClassifier,
    watch: Box<dyn LiveConversationWatch>,
    inner: Mutex<FeedState>,
    work_tx: tokio::sync::mpsc::UnboundedSender<(FeedWork, Option<tokio::sync::oneshot::Sender<()>>)>,
}

impl Feed {
    fn snapshot(&self) -> BotLiveSnapshot {
        let s = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        BotLiveSnapshot {
            bot_id: self.bot_id.clone(),
            epoch: s.epoch.clone(),
            seq: s.seq,
            entries: s.entries.clone(),
            partial: s.partial.clone(),
            state: s.state.clone(),
            question: s.question.clone(),
            handoff: s.handoff.clone(),
            access_request: s.access_request.clone(),
            plan: s.plan.clone(),
            activity: s.activity.clone(),
            queued: s.queued.clone(),
        }
    }

    fn is_ended(&self) -> bool {
        self.watch.is_closed() || self.inner.lock().unwrap_or_else(|e| e.into_inner()).ended
    }

    fn enqueue(&self, work: FeedWork) -> tokio::sync::oneshot::Receiver<()> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let _ = self.work_tx.send((work, Some(tx)));
        rx
    }

    fn enqueue_detached(&self, work: FeedWork) {
        let _ = self.work_tx.send((work, None));
    }

    async fn drain(&self) {
        let rx = self.enqueue(Box::new(|| Box::pin(async {})));
        let _ = rx.await;
    }
}

fn awaits_card_status(entries: &[Arc<LiveTranscriptEntry>]) -> bool {
    entries
        .iter()
        .any(|e| matches!(e.as_ref(), LiveTranscriptEntry::ConnectCard { card, .. } if card.status == BotConnectCardStatus::Pending))
}

fn same_arc_entry(left: &Arc<LiveTranscriptEntry>, right: &Arc<LiveTranscriptEntry>) -> bool {
    Arc::ptr_eq(left, right) || left.as_ref() == right.as_ref()
}

struct ProjectionCore {
    deps: SessionLiveProjectionDeps,
    max_pending: usize,
    classify_retry_ms: i64,
    run_starts: BotRunStarts,
    resuming_bots: Mutex<HashSet<String>>,
    feeds: Mutex<HashMap<String, Arc<Feed>>>,
    opening: Mutex<HashMap<String, Arc<OpeningCell>>>,
    subscribers: Mutex<HashMap<String, Vec<Arc<Mutex<LiveSubscriber>>>>>,
    attaching_subscribers: Mutex<HashMap<String, usize>>,
    run_observers: Mutex<HashMap<String, Vec<(u64, Arc<dyn Fn(usize) + Send + Sync>)>>>,
    last_seq: Mutex<HashMap<String, u64>>,
    transcript_summaries: Mutex<HashMap<String, CachedTranscriptSummary>>,
    next_id: AtomicU64,
}

impl ProjectionCore {
    fn now(&self) -> i64 {
        if let Some(ref f) = self.deps.now { f() } else { crate::error::now_ms() }
    }

    fn new_epoch(&self) -> String {
        if let Some(ref f) = self.deps.new_epoch { f() } else { Uuid::new_v4().to_string() }
    }

    fn report(&self, bot_id: &str, err: String) {
        if let Some(ref f) = self.deps.on_error {
            f(bot_id.to_owned(), err);
        }
    }

    fn has_ui_viewers(&self, bot_id: &str) -> bool {
        let has_subs =
            self.subscribers.lock().unwrap_or_else(|e| e.into_inner()).get(bot_id).is_some_and(|v| !v.is_empty());
        let has_attaching =
            self.attaching_subscribers.lock().unwrap_or_else(|e| e.into_inner()).get(bot_id).copied().unwrap_or(0) > 0;
        has_subs || has_attaching
    }

    fn notify_run_observers(&self, feed: &Feed) {
        let observers: Vec<_> = {
            let map = self.run_observers.lock().unwrap_or_else(|e| e.into_inner());
            map.get(&feed.bot_id).map(|v| v.iter().map(|(_, cb)| Arc::clone(cb)).collect()).unwrap_or_default()
        };
        if observers.is_empty() {
            return;
        }
        let queued = feed.inner.lock().unwrap_or_else(|e| e.into_inner()).queued.len();
        for cb in observers {
            cb(queued);
        }
    }

    fn schedule_flush(self: &Arc<Self>, sub: Arc<Mutex<LiveSubscriber>>, bot_id: String) {
        let core = Arc::clone(self);
        let flush_fn: Box<dyn FnOnce() + Send + 'static> = Box::new(move || {
            let (closed, overflowed, events, sink) = {
                let mut s = sub.lock().unwrap_or_else(|e| e.into_inner());
                s.scheduled = false;
                if s.closed {
                    return;
                }
                let overflowed = s.overflowed;
                s.overflowed = false;
                let events = std::mem::take(&mut s.pending);
                (false, overflowed, events, Arc::clone(&s.sink))
            };
            if closed {
                return;
            }
            if overflowed {
                let maybe_feed = core.feeds.lock().unwrap_or_else(|e| e.into_inner()).get(&bot_id).cloned();
                if let Some(feed) = maybe_feed {
                    let snapshot = feed.snapshot();
                    let ev = SessionBotLiveEvent {
                        bot_id: bot_id.clone(),
                        epoch: snapshot.epoch.clone(),
                        seq: snapshot.seq,
                        body: SessionBotLiveEventBody::Snapshot { snapshot: Box::new(snapshot) },
                    };
                    if let Err(err) = sink.send(ev) {
                        sub.lock().unwrap_or_else(|e| e.into_inner()).closed = true;
                        core.report(&bot_id, err);
                    }
                }
                return;
            }
            for ev in events {
                if sub.lock().unwrap_or_else(|e| e.into_inner()).closed {
                    return;
                }
                if let Err(err) = sink.send(ev) {
                    sub.lock().unwrap_or_else(|e| e.into_inner()).closed = true;
                    core.report(&bot_id, err);
                    return;
                }
            }
        });
        if let Some(ref sched) = self.deps.schedule {
            sched(flush_fn);
        } else {
            tokio::spawn(async move {
                tokio::task::yield_now().await;
                flush_fn();
            });
        }
    }

    fn enqueue_event(self: &Arc<Self>, sub: &Arc<Mutex<LiveSubscriber>>, bot_id: &str, event: SessionBotLiveEvent) {
        let should_schedule = {
            let mut s = sub.lock().unwrap_or_else(|e| e.into_inner());
            if s.closed || s.overflowed {
                return;
            }
            s.pending.push(event);
            if s.pending.len() > self.max_pending {
                s.overflowed = true;
                s.pending.clear();
            }
            if !s.scheduled {
                s.scheduled = true;
                true
            } else {
                false
            }
        };
        if should_schedule {
            self.schedule_flush(Arc::clone(sub), bot_id.to_owned());
        }
    }

    fn emit(self: &Arc<Self>, feed: &Feed, body: SessionBotLiveEventBody) {
        let (epoch, seq) = {
            let mut s = feed.inner.lock().unwrap_or_else(|e| e.into_inner());
            s.seq += 1;
            let seq = s.seq;
            let epoch = s.epoch.clone();
            self.last_seq.lock().unwrap_or_else(|e| e.into_inner()).insert(feed.bot_id.clone(), seq);
            (epoch, seq)
        };
        let event = SessionBotLiveEvent { bot_id: feed.bot_id.clone(), epoch, seq, body };
        let subs: Vec<_> =
            self.subscribers.lock().unwrap_or_else(|e| e.into_inner()).get(&feed.bot_id).cloned().unwrap_or_default();
        for sub in &subs {
            self.enqueue_event(sub, &feed.bot_id, event.clone());
        }
        self.notify_run_observers(feed);
    }

    fn emit_snapshot(self: &Arc<Self>, feed: &Feed) {
        let snapshot = {
            let mut s = feed.inner.lock().unwrap_or_else(|e| e.into_inner());
            s.seq += 1;
            self.last_seq.lock().unwrap_or_else(|e| e.into_inner()).insert(feed.bot_id.clone(), s.seq);
            BotLiveSnapshot {
                bot_id: feed.bot_id.clone(),
                epoch: s.epoch.clone(),
                seq: s.seq,
                entries: s.entries.clone(),
                partial: s.partial.clone(),
                state: s.state.clone(),
                question: s.question.clone(),
                handoff: s.handoff.clone(),
                access_request: s.access_request.clone(),
                plan: s.plan.clone(),
                activity: s.activity.clone(),
                queued: s.queued.clone(),
            }
        };
        let event = SessionBotLiveEvent {
            bot_id: feed.bot_id.clone(),
            epoch: snapshot.epoch.clone(),
            seq: snapshot.seq,
            body: SessionBotLiveEventBody::Snapshot { snapshot: Box::new(snapshot) },
        };
        let subs: Vec<_> =
            self.subscribers.lock().unwrap_or_else(|e| e.into_inner()).get(&feed.bot_id).cloned().unwrap_or_default();
        for sub in &subs {
            self.enqueue_event(sub, &feed.bot_id, event.clone());
        }
        self.notify_run_observers(feed);
    }

    fn waiting_on(&self, s: &FeedState, bot_id: &str) -> bool {
        s.question.is_some()
            || s.handoff.is_some()
            || s.access_request.is_some()
            || s.plan.as_ref().is_some_and(|p| p.status == BotPlanStatus::Pending)
            || self.deps.approval_pending.as_ref().is_some_and(|f| f(bot_id))
    }

    fn compute_activity(&self, s: &FeedState, bot_id: &str) -> Option<BotLiveActivity> {
        if !s.state.is_running() {
            return None;
        }
        let input = BotLiveActivityInput {
            entries: &s.frame_entries,
            docs: &s.frame_docs,
            waiting: self.waiting_on(s, bot_id),
            stopping: s.stopping,
            resuming: s.resuming,
            resumed_from: s.resumed_from.as_deref(),
            started_at: s.started_at,
        };
        // The running state can be heard before the run's first frame: a Resume keeps its mark until then.
        let before_first_frame = match (s.stopping, s.resuming) {
            (true, _) => BotActivityPhase::Stopping,
            (false, true) => BotActivityPhase::Resuming,
            (false, false) => BotActivityPhase::Preparing,
        };
        Some(live_bot_activity(&input).unwrap_or(BotLiveActivity {
            phase: before_first_frame,
            app: None,
            started_at: s.started_at,
            step: None,
        }))
    }

    fn update_activity(self: &Arc<Self>, feed: &Feed) {
        let changed = {
            let mut s = feed.inner.lock().unwrap_or_else(|e| e.into_inner());
            let next = self.compute_activity(&s, &feed.bot_id);
            if next.as_ref().is_some_and(|a| a.phase != BotActivityPhase::Resuming) {
                s.resuming = false;
            }
            if next == s.activity {
                None
            } else {
                s.activity = next.clone();
                Some(next)
            }
        };
        if let Some(activity) = changed {
            self.emit(feed, SessionBotLiveEventBody::Activity { activity });
        }
    }

    fn start_run(&self, s: &mut FeedState, bot_id: &str) {
        let run_key = live_run_key(&s.frame_docs);
        s.started_at = self.run_starts.started_at(bot_id, run_key.as_deref(), &|| self.now());
        s.stopping = false;
        s.resuming = self.resuming_bots.lock().unwrap_or_else(|e| e.into_inner()).remove(bot_id);
        s.resumed_from =
            if s.resuming { s.frame_docs.get("pi.live").and_then(|v| serde_json::to_string(v).ok()) } else { None };
    }

    fn set_state(self: &Arc<Self>, feed: &Feed, state: BotLiveSessionState) {
        let changed = {
            let mut s = feed.inner.lock().unwrap_or_else(|e| e.into_inner());
            if s.state == state {
                false
            } else {
                let was_running = s.state.is_running();
                s.state = state.clone();
                if state.is_running() && !was_running {
                    s.settled = false;
                    self.start_run(&mut s, &feed.bot_id);
                }
                if !state.is_running() {
                    s.stopping = false;
                    s.resuming = false;
                    self.run_starts.ended(&feed.bot_id);
                }
                true
            }
        };
        if changed {
            self.emit(feed, SessionBotLiveEventBody::State { state });
            self.update_activity(feed);
        }
    }

    async fn resolve_cards(&self, feed: &Feed, entries: &[Arc<LiveTranscriptEntry>]) -> Vec<Arc<LiveTranscriptEntry>> {
        let Some(ref resolver) = self.deps.connect_card_status else {
            return entries.to_vec();
        };
        if !awaits_card_status(entries) {
            return entries.to_vec();
        }
        let previous_entries = feed.inner.lock().unwrap_or_else(|e| e.into_inner()).entries.clone();
        let mut resolved = Vec::with_capacity(entries.len());
        for (idx, entry) in entries.iter().enumerate() {
            let LiveTranscriptEntry::ConnectCard { id, card } = entry.as_ref() else {
                resolved.push(Arc::clone(entry));
                continue;
            };
            if card.status != BotConnectCardStatus::Pending {
                resolved.push(Arc::clone(entry));
                continue;
            }
            let status = resolver(feed.bot_id.clone(), card.clone()).await.unwrap_or(card.status);
            if status == card.status {
                resolved.push(Arc::clone(entry));
                continue;
            }
            if let Some(prev) = previous_entries.get(idx)
                && let LiveTranscriptEntry::ConnectCard { id: prev_id, card: prev_card } = prev.as_ref()
                && prev_id == id
                && prev_card.plugin_id == card.plugin_id
                && prev_card.reason == card.reason
                && prev_card.status == status
            {
                resolved.push(Arc::clone(prev));
                continue;
            }
            resolved.push(Arc::new(LiveTranscriptEntry::ConnectCard {
                id: id.clone(),
                card: BotConnectCardEntry { plugin_id: card.plugin_id.clone(), reason: card.reason.clone(), status },
            }));
        }
        resolved
    }

    async fn project_frame(
        &self,
        feed: &Feed,
        entries: &Arc<Vec<EntryRecord>>,
    ) -> (Vec<Arc<LiveTranscriptEntry>>, bool) {
        let base_entries = {
            let mut s = feed.inner.lock().unwrap_or_else(|e| e.into_inner());
            if s.base_entries_ref.as_ref().is_some_and(|r| Arc::ptr_eq(r, entries)) {
                s.base_entries.clone()
            } else {
                let projected = project_bot_transcript_full_arc(entries, Some(&mut s.transcript_checkpoint));
                s.base_entries = projected.clone();
                s.base_entries_ref = Some(Arc::clone(entries));
                projected
            }
        };
        let resolved = self.resolve_cards(feed, &base_entries).await;
        let stable = self.deps.connect_card_status.is_none() || !awaits_card_status(&base_entries);
        (resolved, stable)
    }

    fn apply_entries(self: &Arc<Self>, feed: &Feed, next: Vec<Arc<LiveTranscriptEntry>>) {
        let (prefix_kept, appended) = {
            let mut s = feed.inner.lock().unwrap_or_else(|e| e.into_inner());
            let prev = &s.entries;
            let kept = next.len() >= prev.len() && prev.iter().zip(next.iter()).all(|(a, b)| same_arc_entry(a, b));
            let appended = if kept { next[prev.len()..].to_vec() } else { Vec::new() };
            s.entries = next;
            (kept, appended)
        };
        if !prefix_kept {
            self.emit_snapshot(feed);
            return;
        }
        for entry in appended {
            self.emit(feed, SessionBotLiveEventBody::Entry { entry });
        }
    }

    async fn queued_for(&self, feed: &Feed, docs: &HashMap<String, Value>) -> Vec<BotQueuedMessage> {
        let personal = feed.classifier.personal(docs).await;
        live_queued_messages(docs, &personal)
    }

    async fn on_frame(self: &Arc<Self>, feed: Arc<Feed>, entries: Arc<Vec<EntryRecord>>, docs: HashMap<String, Value>) {
        if feed.is_ended() {
            return;
        }
        let (should_project, same_projected_ref, same_observed_ref) = {
            let mut s = feed.inner.lock().unwrap_or_else(|e| e.into_inner());
            s.frame_entries = Arc::clone(&entries);
            s.frame_docs = docs.clone();
            let run_key = live_run_key(&docs);
            if run_key.is_some() && s.run_key.is_some() && run_key != s.run_key && s.state.is_running() {
                self.start_run(&mut s, &feed.bot_id);
            }
            s.run_key = run_key.clone();
            if s.state.is_running() {
                s.started_at = self.run_starts.started_at(&feed.bot_id, run_key.as_deref(), &|| self.now());
            }
            let same_proj = s.projected_from_ref.as_ref().is_some_and(|r| Arc::ptr_eq(r, &entries));
            let same_obs = s.observed_entries_ref.as_ref().is_some_and(|r| Arc::ptr_eq(r, &entries));
            (s.projected, same_proj, same_obs)
        };

        let mut unwatched_entry_progress = false;
        if should_project {
            if !same_projected_ref {
                let (projected, stable) = self.project_frame(&feed, &entries).await;
                self.apply_entries(&feed, projected);
                feed.inner.lock().unwrap_or_else(|e| e.into_inner()).projected_from_ref =
                    if stable { Some(Arc::clone(&entries)) } else { None };
            }
        } else if !same_observed_ref {
            feed.inner.lock().unwrap_or_else(|e| e.into_inner()).observed_entries_ref = Some(Arc::clone(&entries));
            unwatched_entry_progress = true;
        }

        let partial = live_partial_text(&docs);
        let partial_changed = {
            let mut s = feed.inner.lock().unwrap_or_else(|e| e.into_inner());
            if s.partial != partial {
                s.partial = partial.clone();
                true
            } else {
                false
            }
        };
        if partial_changed {
            unwatched_entry_progress = false;
            self.emit(&feed, SessionBotLiveEventBody::Partial { text: partial });
        }

        let queued = self.queued_for(&feed, &docs).await;
        let queued_changed = {
            let mut s = feed.inner.lock().unwrap_or_else(|e| e.into_inner());
            if s.queued != queued {
                s.queued = queued.clone();
                true
            } else {
                false
            }
        };
        if queued_changed {
            unwatched_entry_progress = false;
            self.emit(&feed, SessionBotLiveEventBody::Queued { queued });
        }

        let run_active = live_run_active(&docs);
        let prev_run_active = feed.inner.lock().unwrap_or_else(|e| e.into_inner()).run_active;
        if run_active == prev_run_active {
            let prev_activity = feed.inner.lock().unwrap_or_else(|e| e.into_inner()).activity.clone();
            self.update_activity(&feed);
            let next_activity = feed.inner.lock().unwrap_or_else(|e| e.into_inner()).activity.clone();
            if unwatched_entry_progress && next_activity == prev_activity {
                self.notify_run_observers(&feed);
            }
            return;
        }

        {
            let mut s = feed.inner.lock().unwrap_or_else(|e| e.into_inner());
            s.run_active = run_active;
            if run_active {
                s.settled = false;
            }
        }
        let fallback_state = feed.inner.lock().unwrap_or_else(|e| e.into_inner()).state.clone();
        let state = (self.deps.state)(feed.bot_id.clone()).await.unwrap_or(fallback_state);
        let (prev_state, prev_activity) = {
            let s = feed.inner.lock().unwrap_or_else(|e| e.into_inner());
            (s.state.clone(), s.activity.clone())
        };
        self.set_state(&feed, state.clone());
        self.update_activity(&feed);
        let (curr_state, curr_activity) = {
            let s = feed.inner.lock().unwrap_or_else(|e| e.into_inner());
            (s.state.clone(), s.activity.clone())
        };
        if unwatched_entry_progress && curr_state == prev_state && curr_activity == prev_activity {
            self.notify_run_observers(&feed);
        }

        if !run_active {
            let should_settle = {
                let mut s = feed.inner.lock().unwrap_or_else(|e| e.into_inner());
                s.stopping = false;
                s.resuming = false;
                self.resuming_bots.lock().unwrap_or_else(|e| e.into_inner()).remove(&feed.bot_id);
                if !s.settled {
                    s.settled = true;
                    true
                } else {
                    false
                }
            };
            if should_settle && let Some(ref cb) = self.deps.on_run_settled {
                cb(feed.bot_id.clone(), state);
            }
            let core = Arc::clone(self);
            let feed_c = Arc::clone(&feed);
            tokio::spawn(async move {
                core.close_if_unwatched(&feed_c).await;
            });
        }
    }

    async fn stop_feed(&self, feed: &Arc<Feed>) {
        feed.inner.lock().unwrap_or_else(|e| e.into_inner()).ended = true;
        feed.classifier.close();
        {
            let mut feeds = self.feeds.lock().unwrap_or_else(|e| e.into_inner());
            if feeds.get(&feed.bot_id).is_some_and(|f| Arc::ptr_eq(f, feed)) {
                feeds.remove(&feed.bot_id);
            }
        }
        let _ = feed.watch.stop().await;
    }

    async fn close_if_unwatched(&self, feed: &Arc<Feed>) {
        if feed.inner.lock().unwrap_or_else(|e| e.into_inner()).run_active {
            return;
        }
        if self.has_ui_viewers(&feed.bot_id) {
            return;
        }
        let has_observers = self
            .run_observers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&feed.bot_id)
            .is_some_and(|v| !v.is_empty());
        if has_observers {
            return;
        }
        self.stop_feed(feed).await;
    }

    async fn open_feed(self: &Arc<Self>, bot_id: &str) -> Result<Arc<Feed>, Arc<FailedOpening>> {
        if let Some(existing) = self.feeds.lock().unwrap_or_else(|e| e.into_inner()).get(bot_id).cloned()
            && !existing.is_ended()
        {
            return Ok(existing);
        }

        let (cell, is_owner) = {
            let mut opening = self.opening.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing_cell) = opening.get(bot_id) {
                (Arc::clone(existing_cell), false)
            } else {
                let cell = Arc::new(OpeningCell { notify: tokio::sync::Notify::new(), result: Mutex::new(None) });
                opening.insert(bot_id.to_owned(), Arc::clone(&cell));
                (cell, true)
            }
        };

        if is_owner {
            // In its own task: a caller that stops waiting never strands the others.
            let core = Arc::clone(self);
            let cell = Arc::clone(&cell);
            let bot_id = bot_id.to_owned();
            tokio::spawn(async move {
                let opening = Arc::clone(&core);
                let opening_bot = bot_id.clone();
                let res = tokio::spawn(async move { opening.open_feed_inner(&opening_bot).await }).await;
                let res = res.unwrap_or_else(|error| {
                    Err(Arc::new(FailedOpening {
                        error: error.to_string(),
                        reported: AtomicBool::new(false),
                        settling: AtomicBool::new(false),
                    }))
                });
                core.opened_feed(&bot_id, &cell, res);
            });
        }
        loop {
            let notified = cell.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if let Some(res) = cell.result.lock().unwrap_or_else(|e| e.into_inner()).clone() {
                return res;
            }
            notified.await;
        }
    }

    /// Move subscribers that outlived the previous feed to the new epoch, then release the waiters.
    fn opened_feed(
        self: &Arc<Self>,
        bot_id: &str,
        cell: &Arc<OpeningCell>,
        res: Result<Arc<Feed>, Arc<FailedOpening>>,
    ) {
        if let Ok(feed) = &res {
            let subs: Vec<_> =
                self.subscribers.lock().unwrap_or_else(|e| e.into_inner()).get(bot_id).cloned().unwrap_or_default();
            if !subs.is_empty() {
                let snapshot = feed.snapshot();
                let ev = SessionBotLiveEvent {
                    bot_id: bot_id.to_owned(),
                    epoch: snapshot.epoch.clone(),
                    seq: snapshot.seq,
                    body: SessionBotLiveEventBody::Snapshot { snapshot: Box::new(snapshot) },
                };
                for sub in &subs {
                    self.enqueue_event(sub, bot_id, ev.clone());
                }
            }
        }
        {
            let mut opening = self.opening.lock().unwrap_or_else(|e| e.into_inner());
            if opening.get(bot_id).is_some_and(|c| Arc::ptr_eq(c, cell)) {
                opening.remove(bot_id);
            }
        }
        *cell.result.lock().unwrap_or_else(|e| e.into_inner()) = Some(res);
        cell.notify.notify_waiters();
    }

    async fn open_feed_inner(self: &Arc<Self>, bot_id: &str) -> Result<Arc<Feed>, Arc<FailedOpening>> {
        let fail = |msg: String| {
            Arc::new(FailedOpening { error: msg, reported: AtomicBool::new(false), settling: AtomicBool::new(false) })
        };

        let conversation = (self.deps.conversation)(bot_id.to_owned()).await.map_err(fail)?;
        let watch = conversation.watch().await.map_err(fail)?;
        let initial = watch.value();
        let initial_entries = Arc::new(initial.entries);
        let initial_docs = initial.docs;

        let epoch = self.new_epoch();
        let seq = self.last_seq.lock().unwrap_or_else(|e| e.into_inner()).get(bot_id).copied().unwrap_or(0);
        let state = (self.deps.state)(bot_id.to_owned()).await.map_err(fail)?;
        let question = self.deps.question.as_ref().and_then(|f| f(bot_id));
        let handoff = self.deps.handoff.as_ref().and_then(|f| f(bot_id));
        let access_request = self.deps.access_request.as_ref().and_then(|f| f(bot_id));
        let plan = match &self.deps.plan {
            Some(f) => f(bot_id.to_owned()).await,
            None => None,
        };

        let (work_tx, mut work_rx) =
            tokio::sync::mpsc::unbounded_channel::<(FeedWork, Option<tokio::sync::oneshot::Sender<()>>)>();
        tokio::spawn(async move {
            while let Some((work, done)) = work_rx.recv().await {
                work().await;
                if let Some(tx) = done {
                    let _ = tx.send(());
                }
            }
        });

        let feed_holder: Arc<Mutex<Option<std::sync::Weak<Feed>>>> = Arc::new(Mutex::new(None));
        let core_retry = Arc::clone(self);
        let holder_retry = Arc::clone(&feed_holder);
        let bot_id_owned = bot_id.to_owned();
        let quiet_fn = Arc::clone(&self.deps.quiet_inputs);
        let core_now = Arc::clone(self);
        let core_rep = Arc::clone(self);
        let bot_id_rep = bot_id.to_owned();
        let classifier = create_queued_input_classifier(QueuedInputClassifierDeps {
            classify: Arc::new(move |ids| quiet_fn(bot_id_owned.clone(), ids)),
            now: Arc::new(move || core_now.now()),
            retry_ms: self.classify_retry_ms,
            report: Arc::new(move |err| core_rep.report(&bot_id_rep, err)),
            retry: Arc::new(move || {
                let maybe_feed =
                    holder_retry.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|w| w.upgrade());
                if let Some(feed) = maybe_feed {
                    let core = Arc::clone(&core_retry);
                    let feed_c = Arc::clone(&feed);
                    feed.enqueue_detached(Box::new(move || {
                        Box::pin(async move {
                            if feed_c.is_ended() {
                                return;
                            }
                            let docs = feed_c.inner.lock().unwrap_or_else(|e| e.into_inner()).frame_docs.clone();
                            let queued = core.queued_for(&feed_c, &docs).await;
                            let changed = {
                                let mut s = feed_c.inner.lock().unwrap_or_else(|e| e.into_inner());
                                if s.queued != queued {
                                    s.queued = queued.clone();
                                    true
                                } else {
                                    false
                                }
                            };
                            if changed {
                                core.emit(&feed_c, SessionBotLiveEventBody::Queued { queued });
                            }
                        })
                    }));
                }
            }),
            set_timer: None,
        });

        let feed = Arc::new(Feed {
            bot_id: bot_id.to_owned(),
            classifier,
            watch,
            work_tx,
            inner: Mutex::new(FeedState {
                epoch,
                seq,
                entries: Vec::new(),
                partial: live_partial_text(&initial_docs),
                state: state.clone(),
                question,
                handoff,
                access_request,
                plan,
                activity: None,
                queued: Vec::new(),
                started_at: self.now(),
                stopping: false,
                resuming: false,
                resumed_from: None,
                frame_entries: Arc::clone(&initial_entries),
                frame_docs: initial_docs.clone(),
                projected: false,
                transcript_checkpoint: create_bot_transcript_checkpoint(),
                base_entries_ref: None,
                base_entries: Vec::new(),
                observed_entries_ref: Some(Arc::clone(&initial_entries)),
                projected_from_ref: None,
                run_active: live_run_active(&initial_docs),
                settled: false,
                run_key: live_run_key(&initial_docs),
                ended: false,
            }),
        });
        *feed_holder.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::downgrade(&feed));

        if self.has_ui_viewers(bot_id) {
            let (projected, stable) = self.project_frame(&feed, &initial_entries).await;
            let mut s = feed.inner.lock().unwrap_or_else(|e| e.into_inner());
            s.entries = projected;
            s.projected = true;
            s.projected_from_ref = if stable { Some(Arc::clone(&initial_entries)) } else { None };
        }

        {
            let mut s = feed.inner.lock().unwrap_or_else(|e| e.into_inner());
            if s.state.is_running() {
                self.start_run(&mut s, bot_id);
            } else {
                self.run_starts.ended(bot_id);
            }
            s.activity = self.compute_activity(&s, bot_id);
        }
        let initial_queued = self.queued_for(&feed, &initial_docs).await;
        feed.inner.lock().unwrap_or_else(|e| e.into_inner()).queued = initial_queued;

        self.feeds.lock().unwrap_or_else(|e| e.into_inner()).insert(bot_id.to_owned(), Arc::clone(&feed));

        // Watch closure cleans up the feed entry.
        let closed_fut = feed.watch.closed();
        let core_end = Arc::clone(self);
        let feed_end = Arc::clone(&feed);
        tokio::spawn(async move {
            let _ = closed_fut.await;
            feed_end.inner.lock().unwrap_or_else(|e| e.into_inner()).ended = true;
            let mut feeds = core_end.feeds.lock().unwrap_or_else(|e| e.into_inner());
            if feeds.get(&feed_end.bot_id).is_some_and(|f| Arc::ptr_eq(f, &feed_end)) {
                feeds.remove(&feed_end.bot_id);
            }
        });

        let core_frame = Arc::clone(self);
        let feed_frame = Arc::clone(&feed);
        if let Err(err) = feed.watch.start(Arc::new(move |view| {
            let core = Arc::clone(&core_frame);
            let feed = Arc::clone(&feed_frame);
            let feed_work = Arc::clone(&feed);
            let entries = Arc::new(view.entries);
            let docs = view.docs;
            let rx = feed.enqueue(Box::new(move || {
                Box::pin(async move {
                    core.on_frame(feed_work, entries, docs).await;
                })
            }));
            Box::pin(async move {
                let _ = rx.await;
            })
        })) {
            feed.inner.lock().unwrap_or_else(|e| e.into_inner()).ended = true;
            let mut feeds = self.feeds.lock().unwrap_or_else(|e| e.into_inner());
            if feeds.get(bot_id).is_some_and(|f| Arc::ptr_eq(f, &feed)) {
                feeds.remove(bot_id);
            }
            return Err(fail(err));
        }

        Ok(feed)
    }

    async fn ensure_projected(self: &Arc<Self>, feed: &Arc<Feed>, already_projected_on_open: bool) {
        let core = Arc::clone(self);
        let feed_c = Arc::clone(feed);
        let rx = feed.enqueue(Box::new(move || {
            Box::pin(async move {
                if feed_c.is_ended() {
                    return;
                }
                let (is_projected, frame_entries, awaits_cards) = {
                    let s = feed_c.inner.lock().unwrap_or_else(|e| e.into_inner());
                    (s.projected, Arc::clone(&s.frame_entries), awaits_card_status(&s.base_entries))
                };
                if !is_projected {
                    let (projected, stable) = core.project_frame(&feed_c, &frame_entries).await;
                    let mut s = feed_c.inner.lock().unwrap_or_else(|e| e.into_inner());
                    s.entries = projected;
                    s.projected = true;
                    s.projected_from_ref = if stable { Some(frame_entries) } else { None };
                    return;
                }
                if !already_projected_on_open || core.deps.connect_card_status.is_none() || !awaits_cards {
                    return;
                }
                let Ok(conv) = (core.deps.conversation)(feed_c.bot_id.clone()).await else {
                    return;
                };
                let Ok(raw_entries) = conv.context().await else {
                    return;
                };
                let entries_arc = Arc::new(raw_entries);
                let base_entries = {
                    let mut s = feed_c.inner.lock().unwrap_or_else(|e| e.into_inner());
                    let projected = project_bot_transcript_full_arc(&entries_arc, Some(&mut s.transcript_checkpoint));
                    s.base_entries = projected.clone();
                    s.base_entries_ref = Some(entries_arc);
                    projected
                };
                let resolved = core.resolve_cards(&feed_c, &base_entries).await;
                core.apply_entries(&feed_c, resolved);
                feed_c.inner.lock().unwrap_or_else(|e| e.into_inner()).projected_from_ref = None;
            })
        }));
        let _ = rx.await;
    }

    async fn reproject(self: &Arc<Self>, feed: &Arc<Feed>) {
        let core = Arc::clone(self);
        let feed_c = Arc::clone(feed);
        let rx = feed.enqueue(Box::new(move || {
            Box::pin(async move {
                let is_projected = {
                    let s = feed_c.inner.lock().unwrap_or_else(|e| e.into_inner());
                    !s.ended && s.projected
                };
                if !is_projected {
                    return;
                }
                let Ok(conv) = (core.deps.conversation)(feed_c.bot_id.clone()).await else {
                    return;
                };
                let Ok(raw_entries) = conv.context().await else {
                    return;
                };
                let entries_arc = Arc::new(raw_entries);
                let base_entries = {
                    let mut s = feed_c.inner.lock().unwrap_or_else(|e| e.into_inner());
                    let projected = project_bot_transcript_full_arc(&entries_arc, Some(&mut s.transcript_checkpoint));
                    s.base_entries = projected.clone();
                    s.base_entries_ref = Some(entries_arc);
                    projected
                };
                let resolved = core.resolve_cards(&feed_c, &base_entries).await;
                core.apply_entries(&feed_c, resolved);
                feed_c.inner.lock().unwrap_or_else(|e| e.into_inner()).projected_from_ref = None;
            })
        }));
        let _ = rx.await;
    }

    async fn sync_question(self: &Arc<Self>, feed: &Arc<Feed>) {
        let core = Arc::clone(self);
        let feed_c = Arc::clone(feed);
        let rx = feed.enqueue(Box::new(move || {
            Box::pin(async move {
                let question = core.deps.question.as_ref().and_then(|f| f(&feed_c.bot_id));
                let changed = {
                    let mut s = feed_c.inner.lock().unwrap_or_else(|e| e.into_inner());
                    if question.as_ref().map(|q| &q.wait_id) == s.question.as_ref().map(|q| &q.wait_id) {
                        false
                    } else {
                        s.question = question.clone();
                        true
                    }
                };
                if changed {
                    core.emit(&feed_c, SessionBotLiveEventBody::Question { question });
                    core.update_activity(&feed_c);
                }
            })
        }));
        let _ = rx.await;
    }

    async fn sync_handoff(self: &Arc<Self>, feed: &Arc<Feed>) {
        let core = Arc::clone(self);
        let feed_c = Arc::clone(feed);
        let rx = feed.enqueue(Box::new(move || {
            Box::pin(async move {
                let handoff = core.deps.handoff.as_ref().and_then(|f| f(&feed_c.bot_id));
                let changed = {
                    let mut s = feed_c.inner.lock().unwrap_or_else(|e| e.into_inner());
                    if handoff.as_ref().map(|h| &h.wait_id) == s.handoff.as_ref().map(|h| &h.wait_id) {
                        false
                    } else {
                        s.handoff = handoff.clone();
                        true
                    }
                };
                if changed {
                    core.emit(&feed_c, SessionBotLiveEventBody::Handoff { handoff });
                    core.update_activity(&feed_c);
                }
            })
        }));
        let _ = rx.await;
    }

    async fn sync_access_request(self: &Arc<Self>, feed: &Arc<Feed>) {
        let core = Arc::clone(self);
        let feed_c = Arc::clone(feed);
        let rx = feed.enqueue(Box::new(move || {
            Box::pin(async move {
                let access_request = core.deps.access_request.as_ref().and_then(|f| f(&feed_c.bot_id));
                let changed = {
                    let mut s = feed_c.inner.lock().unwrap_or_else(|e| e.into_inner());
                    if access_request.as_ref().map(|a| &a.wait_id) == s.access_request.as_ref().map(|a| &a.wait_id) {
                        false
                    } else {
                        s.access_request = access_request.clone();
                        true
                    }
                };
                if changed {
                    core.emit(&feed_c, SessionBotLiveEventBody::AccessRequest { access_request });
                    core.update_activity(&feed_c);
                }
            })
        }));
        let _ = rx.await;
    }

    async fn sync_plan(self: &Arc<Self>, feed: &Arc<Feed>) {
        let core = Arc::clone(self);
        let feed_c = Arc::clone(feed);
        let rx = feed.enqueue(Box::new(move || {
            Box::pin(async move {
                let plan = match &core.deps.plan {
                    Some(f) => f(feed_c.bot_id.clone()).await,
                    None => None,
                };
                let changed = {
                    let mut s = feed_c.inner.lock().unwrap_or_else(|e| e.into_inner());
                    if plan.as_ref().map(|p| (&p.plan_id, p.revision))
                        == s.plan.as_ref().map(|p| (&p.plan_id, p.revision))
                    {
                        false
                    } else {
                        s.plan = plan.clone();
                        true
                    }
                };
                if changed {
                    core.emit(&feed_c, SessionBotLiveEventBody::Plan { plan });
                    core.update_activity(&feed_c);
                }
            })
        }));
        let _ = rx.await;
    }

    async fn needs_you_now(&self, bot_id: &str) -> bool {
        if self.deps.question.as_ref().and_then(|f| f(bot_id)).is_some() {
            return true;
        }
        if self.deps.handoff.as_ref().and_then(|f| f(bot_id)).is_some() {
            return true;
        }
        if self.deps.access_request.as_ref().and_then(|f| f(bot_id)).is_some() {
            return true;
        }
        if self.deps.approval_pending.as_ref().is_some_and(|f| f(bot_id)) {
            return true;
        }
        if let Some(ref plan_fn) = self.deps.plan
            && plan_fn(bot_id.to_owned()).await.is_some_and(|p| p.status == BotPlanStatus::Pending)
        {
            return true;
        }
        if let Some(ref issue_fn) = self.deps.issue_pending
            && issue_fn(bot_id.to_owned()).await
        {
            return true;
        }
        false
    }

    async fn transcript_summary(
        &self,
        bot_id: &str,
        conversation: &Arc<dyn LiveConversationPort>,
    ) -> Result<CachedTranscriptSummary, String> {
        let newest = conversation.newest_entry_id().await?;
        let key = format!("{}:{}", conversation.id(), newest.map(|n| n.to_string()).unwrap_or_default());
        if let Some(cached) = self.transcript_summaries.lock().unwrap_or_else(|e| e.into_inner()).get(bot_id).cloned()
            && cached.key == key
        {
            return Ok(cached);
        }
        let raw_entries = conversation.context().await?;
        let entries = project_bot_transcript_full(&raw_entries, None);
        let preview = bot_transcript_preview(&entries);
        let summary = CachedTranscriptSummary {
            key,
            preview: preview.as_ref().map(|p| p.text.clone()),
            updated_at: preview.and_then(|p| p.at),
            last_reply_at: bot_last_reply_at(&entries),
            recent_reply_at: bot_recent_reply_times(&entries, None),
            last_turn_end: bot_last_turn_end(&entries),
        };
        self.transcript_summaries.lock().unwrap_or_else(|e| e.into_inner()).insert(bot_id.to_owned(), summary.clone());
        Ok(summary)
    }
}

/// Real session-backed async live projection (`createBotLiveProjection`).
#[derive(Clone)]
pub struct SessionBotLiveProjection {
    core: Arc<ProjectionCore>,
}

/// Construct a [`SessionBotLiveProjection`] (`createBotLiveProjection`).
pub fn create_session_live_projection(deps: SessionLiveProjectionDeps) -> SessionBotLiveProjection {
    let max_pending = deps.max_pending.unwrap_or(BOT_LIVE_MAX_PENDING_EVENTS);
    let classify_retry_ms = deps.classify_retry_ms.unwrap_or(1_000);
    let run_starts = deps.run_starts.clone().unwrap_or_else(create_bot_run_starts);
    SessionBotLiveProjection {
        core: Arc::new(ProjectionCore {
            deps,
            max_pending,
            classify_retry_ms,
            run_starts,
            resuming_bots: Mutex::new(HashSet::new()),
            feeds: Mutex::new(HashMap::new()),
            opening: Mutex::new(HashMap::new()),
            subscribers: Mutex::new(HashMap::new()),
            attaching_subscribers: Mutex::new(HashMap::new()),
            run_observers: Mutex::new(HashMap::new()),
            last_seq: Mutex::new(HashMap::new()),
            transcript_summaries: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
        }),
    }
}

impl BotTurnIntentTarget for SessionBotLiveProjection {
    fn notify_stopping(&self, bot_id: &str) {
        SessionBotLiveProjection::notify_stopping(self, bot_id);
    }

    fn cancel_stopping(&self, bot_id: &str) {
        SessionBotLiveProjection::cancel_stopping(self, bot_id);
    }

    fn notify_resuming(&self, bot_id: &str) {
        SessionBotLiveProjection::notify_resuming(self, bot_id);
    }
}

impl SessionBotLiveProjection {
    /// Subscribe a window sink to `bot_id`; returns an immediate snapshot and unsubscribe handle.
    pub async fn subscribe(
        &self,
        bot_id: &str,
        sink: Arc<dyn SessionBotLiveSink>,
    ) -> Result<BotLiveSubscription, String> {
        let sub_id = self.core.next_id.fetch_add(1, Ordering::SeqCst);
        let subscriber = Arc::new(Mutex::new(LiveSubscriber {
            id: sub_id,
            sink,
            pending: Vec::new(),
            overflowed: false,
            scheduled: false,
            closed: false,
        }));
        {
            let mut attaching = self.core.attaching_subscribers.lock().unwrap_or_else(|e| e.into_inner());
            *attaching.entry(bot_id.to_owned()).or_insert(0) += 1;
        }
        struct AttachGuard<'a> {
            core: &'a ProjectionCore,
            bot_id: String,
        }
        impl Drop for AttachGuard<'_> {
            fn drop(&mut self) {
                let mut attaching = self.core.attaching_subscribers.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(count) = attaching.get_mut(&self.bot_id) {
                    if *count <= 1 {
                        attaching.remove(&self.bot_id);
                    } else {
                        *count -= 1;
                    }
                }
            }
        }
        let _guard = AttachGuard { core: &self.core, bot_id: bot_id.to_owned() };

        let had_projected_feed = self
            .core
            .feeds
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(bot_id)
            .is_some_and(|f| f.inner.lock().unwrap_or_else(|e| e.into_inner()).projected);
        let feed = self.core.open_feed(bot_id).await.map_err(|f| f.error.clone())?;
        self.core.ensure_projected(&feed, had_projected_feed).await;
        self.core.sync_question(&feed).await;
        self.core.sync_handoff(&feed).await;
        self.core.sync_access_request(&feed).await;
        self.core.sync_plan(&feed).await;

        self.core
            .subscribers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(bot_id.to_owned())
            .or_default()
            .push(Arc::clone(&subscriber));

        let snapshot = feed.snapshot();
        let core_unsub = Arc::clone(&self.core);
        let bot_id_owned = bot_id.to_owned();
        let sub_unsub = Arc::clone(&subscriber);
        Ok(BotLiveSubscription {
            snapshot,
            unsub: Some(Box::new(move || {
                sub_unsub.lock().unwrap_or_else(|e| e.into_inner()).closed = true;
                {
                    let mut map = core_unsub.subscribers.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(list) = map.get_mut(&bot_id_owned) {
                        list.retain(|s| s.lock().unwrap_or_else(|e| e.into_inner()).id != sub_id);
                        if list.is_empty() {
                            map.remove(&bot_id_owned);
                        }
                    }
                }
                let maybe_feed = core_unsub.feeds.lock().unwrap_or_else(|e| e.into_inner()).get(&bot_id_owned).cloned();
                if let Some(live) = maybe_feed {
                    if !core_unsub.has_ui_viewers(&bot_id_owned) {
                        let mut s = live.inner.lock().unwrap_or_else(|e| e.into_inner());
                        s.projected = false;
                        s.projected_from_ref = None;
                        s.observed_entries_ref = Some(Arc::clone(&s.frame_entries));
                    }
                    let core = Arc::clone(&core_unsub);
                    tokio::spawn(async move {
                        core.close_if_unwatched(&live).await;
                    });
                }
            })),
        })
    }

    /// Observe live progress and personal queued-input count without projecting transcript entries.
    pub async fn observe_run(
        &self,
        bot_id: &str,
        on_progress: Arc<dyn Fn(usize) + Send + Sync>,
    ) -> Result<BotLiveRunObservation, String> {
        let obs_id = self.core.next_id.fetch_add(1, Ordering::SeqCst);
        self.core
            .run_observers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(bot_id.to_owned())
            .or_default()
            .push((obs_id, on_progress));

        let feed = match self.core.open_feed(bot_id).await {
            Ok(f) => f,
            Err(fail) => {
                let mut map = self.core.run_observers.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(list) = map.get_mut(bot_id) {
                    list.retain(|(id, _)| *id != obs_id);
                    if list.is_empty() {
                        map.remove(bot_id);
                    }
                }
                return Err(fail.error.clone());
            }
        };
        feed.drain().await;
        let queued = feed.inner.lock().unwrap_or_else(|e| e.into_inner()).queued.len();
        let core_unsub = Arc::clone(&self.core);
        let bot_id_owned = bot_id.to_owned();
        Ok(BotLiveRunObservation {
            queued,
            unsub: Some(Box::new(move || {
                {
                    let mut map = core_unsub.run_observers.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(list) = map.get_mut(&bot_id_owned) {
                        list.retain(|(id, _)| *id != obs_id);
                        if list.is_empty() {
                            map.remove(&bot_id_owned);
                        }
                    }
                }
                let maybe_feed = core_unsub.feeds.lock().unwrap_or_else(|e| e.into_inner()).get(&bot_id_owned).cloned();
                if let (Some(live), Ok(runtime)) = (maybe_feed, tokio::runtime::Handle::try_current()) {
                    let core = Arc::clone(&core_unsub);
                    runtime.spawn(async move {
                        core.close_if_unwatched(&live).await;
                    });
                }
            })),
        })
    }

    /// Notify that `bot_id`'s session state changed; starts a feed for a running reply.
    pub fn notify_state(&self, bot_id: &str, state: BotLiveSessionState) {
        if !state.is_running() {
            self.core.resuming_bots.lock().unwrap_or_else(|e| e.into_inner()).remove(bot_id);
        }
        let existing = self.core.feeds.lock().unwrap_or_else(|e| e.into_inner()).get(bot_id).cloned();
        if let Some(feed) = existing
            && !feed.is_ended()
        {
            let core = Arc::clone(&self.core);
            let feed_c = Arc::clone(&feed);
            feed.enqueue_detached(Box::new(move || {
                Box::pin(async move {
                    core.set_state(&feed_c, state);
                })
            }));
            return;
        }
        let has_subs =
            self.core.subscribers.lock().unwrap_or_else(|e| e.into_inner()).get(bot_id).is_some_and(|v| !v.is_empty());
        let wanted = state.is_running() || has_subs;
        if !wanted || state.is_unavailable() {
            return;
        }
        let core = Arc::clone(&self.core);
        let bot_id_owned = bot_id.to_owned();
        tokio::spawn(async move {
            match core.open_feed(&bot_id_owned).await {
                Ok(opened) => {
                    let core_c = Arc::clone(&core);
                    let opened_c = Arc::clone(&opened);
                    let bot_c = bot_id_owned.clone();
                    opened.enqueue_detached(Box::new(move || {
                        Box::pin(async move {
                            let fallback = opened_c.inner.lock().unwrap_or_else(|e| e.into_inner()).state.clone();
                            let latest = (core_c.deps.state)(bot_c).await.unwrap_or(fallback);
                            core_c.set_state(&opened_c, latest.clone());
                            if state.is_running() && !latest.is_running() {
                                let should_settle = {
                                    let mut s = opened_c.inner.lock().unwrap_or_else(|e| e.into_inner());
                                    if !s.settled {
                                        s.settled = true;
                                        true
                                    } else {
                                        false
                                    }
                                };
                                if should_settle {
                                    if let Some(ref cb) = core_c.deps.on_run_settled {
                                        cb(opened_c.bot_id.clone(), latest);
                                    }
                                    core_c.close_if_unwatched(&opened_c).await;
                                }
                            }
                        })
                    }));
                }
                Err(failed) => {
                    if !failed.reported.swap(true, Ordering::SeqCst) {
                        core.report(&bot_id_owned, failed.error.clone());
                    }
                    if !state.is_running() || failed.settling.swap(true, Ordering::SeqCst) {
                        return;
                    }
                    match (core.deps.state)(bot_id_owned.clone()).await {
                        Ok(latest) => {
                            if !latest.is_running()
                                && let Some(ref cb) = core.deps.on_run_settled
                            {
                                cb(bot_id_owned, latest);
                            }
                        }
                        Err(err) => core.report(&bot_id_owned, err),
                    }
                }
            }
        });
    }

    /// Announce that the person pressed Stop.
    pub fn notify_stopping(&self, bot_id: &str) {
        let Some(feed) = self.core.feeds.lock().unwrap_or_else(|e| e.into_inner()).get(bot_id).cloned() else {
            return;
        };
        if feed.is_ended() {
            return;
        }
        let core = Arc::clone(&self.core);
        let feed_c = Arc::clone(&feed);
        feed.enqueue_detached(Box::new(move || {
            Box::pin(async move {
                {
                    let mut s = feed_c.inner.lock().unwrap_or_else(|e| e.into_inner());
                    if !s.state.is_running() {
                        return;
                    }
                    s.stopping = true;
                }
                core.update_activity(&feed_c);
            })
        }));
    }

    /// Mark that `bot_id`'s next run is a Resume.
    pub fn notify_resuming(&self, bot_id: &str) {
        self.core.resuming_bots.lock().unwrap_or_else(|e| e.into_inner()).insert(bot_id.to_owned());
    }

    /// Take back Stopping when Stop failed.
    pub fn cancel_stopping(&self, bot_id: &str) {
        let Some(feed) = self.core.feeds.lock().unwrap_or_else(|e| e.into_inner()).get(bot_id).cloned() else {
            return;
        };
        if feed.is_ended() {
            return;
        }
        let core = Arc::clone(&self.core);
        let feed_c = Arc::clone(&feed);
        feed.enqueue_detached(Box::new(move || {
            Box::pin(async move {
                feed_c.inner.lock().unwrap_or_else(|e| e.into_inner()).stopping = false;
                core.update_activity(&feed_c);
            })
        }));
    }

    /// Re-derive live activity on an open feed.
    pub async fn refresh_activity(&self, bot_id: &str) {
        let Some(feed) = self.core.feeds.lock().unwrap_or_else(|e| e.into_inner()).get(bot_id).cloned() else {
            return;
        };
        if feed.is_ended() {
            return;
        }
        let core = Arc::clone(&self.core);
        let feed_c = Arc::clone(&feed);
        let rx = feed.enqueue(Box::new(move || {
            Box::pin(async move {
                core.update_activity(&feed_c);
            })
        }));
        let _ = rx.await;
    }

    /// Re-read the transcript and push a snapshot if changed.
    pub async fn refresh(&self, bot_id: &str) {
        let Some(feed) = self.core.feeds.lock().unwrap_or_else(|e| e.into_inner()).get(bot_id).cloned() else {
            return;
        };
        let should = {
            let s = feed.inner.lock().unwrap_or_else(|e| e.into_inner());
            !s.ended && s.projected
        };
        if should {
            self.core.reproject(&feed).await;
        }
    }

    /// Sync the Bot's pending question.
    pub async fn refresh_question(&self, bot_id: &str) {
        let Some(feed) = self.core.feeds.lock().unwrap_or_else(|e| e.into_inner()).get(bot_id).cloned() else {
            return;
        };
        if !feed.is_ended() {
            self.core.sync_question(&feed).await;
        }
    }

    /// Sync the Bot's pending hand-off.
    pub async fn refresh_handoff(&self, bot_id: &str) {
        let Some(feed) = self.core.feeds.lock().unwrap_or_else(|e| e.into_inner()).get(bot_id).cloned() else {
            return;
        };
        if !feed.is_ended() {
            self.core.sync_handoff(&feed).await;
        }
    }

    /// Sync the Bot's pending access request.
    pub async fn refresh_access_request(&self, bot_id: &str) {
        let Some(feed) = self.core.feeds.lock().unwrap_or_else(|e| e.into_inner()).get(bot_id).cloned() else {
            return;
        };
        if !feed.is_ended() {
            self.core.sync_access_request(&feed).await;
        }
    }

    /// Sync the Bot's pending plan.
    pub async fn refresh_plan(&self, bot_id: &str) {
        let Some(feed) = self.core.feeds.lock().unwrap_or_else(|e| e.into_inner()).get(bot_id).cloned() else {
            return;
        };
        if !feed.is_ended() {
            self.core.sync_plan(&feed).await;
        }
    }

    /// Cheap `needsYou` check without opening or reading the transcript.
    pub async fn needs_you(&self, bot_id: &str) -> Result<bool, String> {
        let open_feed =
            self.core.feeds.lock().unwrap_or_else(|e| e.into_inner()).get(bot_id).is_some_and(|f| !f.is_ended());
        if !open_feed && (self.core.deps.state)(bot_id.to_owned()).await?.is_unavailable() {
            return Ok(false);
        }
        Ok(self.core.needs_you_now(bot_id).await)
    }

    /// Sidebar summary for `bot_id` (`summary`).
    pub async fn summary(&self, bot_id: &str) -> Result<BotLiveSummary, String> {
        let open_feed =
            self.core.feeds.lock().unwrap_or_else(|e| e.into_inner()).get(bot_id).filter(|f| !f.is_ended()).cloned();
        if let Some(feed) = open_feed {
            feed.drain().await;
            let (projected, entries_snapshot, feed_state) = {
                let s = feed.inner.lock().unwrap_or_else(|e| e.into_inner());
                (s.projected, if s.projected { s.entries.clone() } else { Vec::new() }, s.state.clone())
            };
            if projected {
                let owned: Vec<LiveTranscriptEntry> = entries_snapshot.iter().map(|e| (**e).clone()).collect();
                let preview = bot_transcript_preview(&owned);
                let last_turn_end = bot_last_turn_end(&owned);
                return Ok(BotLiveSummary {
                    bot_id: bot_id.to_owned(),
                    preview: preview.as_ref().map(|p| p.text.clone()),
                    updated_at: preview.and_then(|p| p.at),
                    state: feed_state,
                    needs_you: self.core.needs_you_now(bot_id).await,
                    last_reply_at: bot_last_reply_at(&owned),
                    recent_reply_at: Some(bot_recent_reply_times(&owned, None)),
                    last_turn_end,
                });
            }
            let conversation = (self.core.deps.conversation)(bot_id.to_owned()).await?;
            let transcript = self.core.transcript_summary(bot_id, &conversation).await?;
            return Ok(BotLiveSummary {
                bot_id: bot_id.to_owned(),
                preview: transcript.preview,
                updated_at: transcript.updated_at,
                state: feed_state,
                needs_you: self.core.needs_you_now(bot_id).await,
                last_reply_at: transcript.last_reply_at,
                recent_reply_at: Some(transcript.recent_reply_at),
                last_turn_end: transcript.last_turn_end,
            });
        }

        let state = (self.core.deps.state)(bot_id.to_owned()).await?;
        if state.is_unavailable() {
            return Ok(BotLiveSummary {
                bot_id: bot_id.to_owned(),
                preview: None,
                updated_at: None,
                state,
                needs_you: false,
                last_reply_at: None,
                recent_reply_at: None,
                last_turn_end: None,
            });
        }
        let conversation = (self.core.deps.conversation)(bot_id.to_owned()).await?;
        let transcript = self.core.transcript_summary(bot_id, &conversation).await?;
        Ok(BotLiveSummary {
            bot_id: bot_id.to_owned(),
            preview: transcript.preview,
            updated_at: transcript.updated_at,
            state,
            needs_you: self.core.needs_you_now(bot_id).await,
            last_reply_at: transcript.last_reply_at,
            recent_reply_at: Some(transcript.recent_reply_at),
            last_turn_end: transcript.last_turn_end,
        })
    }

    /// Lets go of every feed without waiting for its session, as a crash would.
    pub fn abandon(&self) {
        for (_, feed) in std::mem::take(&mut *self.core.feeds.lock().unwrap_or_else(|e| e.into_inner())) {
            feed.inner.lock().unwrap_or_else(|e| e.into_inner()).ended = true;
            feed.classifier.close();
        }
    }

    /// Close one Bot's feed (or all feeds when `bot_id` is `None`).
    pub async fn close(&self, bot_id: Option<&str>) {
        let targets: Vec<Arc<Feed>> = {
            let feeds = self.core.feeds.lock().unwrap_or_else(|e| e.into_inner());
            match bot_id {
                Some(id) => feeds.get(id).cloned().into_iter().collect(),
                None => feeds.values().cloned().collect(),
            }
        };
        {
            let mut subs = self.core.subscribers.lock().unwrap_or_else(|e| e.into_inner());
            let mut last_seq = self.core.last_seq.lock().unwrap_or_else(|e| e.into_inner());
            let keys: Vec<String> = subs.keys().cloned().collect();
            for key in keys {
                if bot_id.is_some_and(|id| id != key) {
                    continue;
                }
                if let Some(list) = subs.remove(&key) {
                    for sub in list {
                        sub.lock().unwrap_or_else(|e| e.into_inner()).closed = true;
                    }
                }
                last_seq.remove(&key);
            }
        }
        let closing = |key: &String| bot_id.is_none_or(|id| id == key);
        self.core.run_observers.lock().unwrap_or_else(|e| e.into_inner()).retain(|key, _| !closing(key));
        for feed in targets {
            self.core.stop_feed(&feed).await;
        }
    }
}
