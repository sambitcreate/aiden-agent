//! Bot transcript and live session projection (`main/services/bot-runtime/live-projection.ts`).

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use aiden_bots::scheduled_routines::{BOT_ROUTINE_SILENT_TOKEN, bot_routine_prompt_of};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::bot_input_entry::{
    BOT_MESSAGE_INPUT_KIND, BOT_PEER_INPUT_KIND, BOT_PERSON_INPUT_KIND, BOT_ROUTINE_INPUT_KIND, is_bot_input_entry_kind,
};
use crate::durable_harness::{
    ASSISTANT_ENTRY_KIND, DurableConversation, DurableError, EntryPage, EntryRecord, EntryScanOrder,
    TOOL_RESULT_ENTRY_KIND, USER_ENTRY_KIND,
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
    let mut parts = Vec::new();
    let mut images = 0usize;
    for msg in model {
        if let Some(content) = msg.get("content").and_then(Value::as_array) {
            for block in content {
                match block.get("type").and_then(Value::as_str) {
                    Some("text") => {
                        if let Some(t) = block.get("text").and_then(Value::as_str) {
                            parts.push(t);
                        }
                    }
                    Some("image") => {
                        images += 1;
                    }
                    _ => {}
                }
            }
        }
    }
    (parts.join(""), images)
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
