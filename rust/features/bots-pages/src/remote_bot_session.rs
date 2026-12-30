//! Remote Bot session projection, pagination, event application, and follower state machine
//! (`renderer/lib/hosts/remote-bot-session.ts` + `remote-bot-session-follower.ts`).

use std::collections::HashSet;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::chat_pane::BotPendingQuestion;
use crate::chat_pause::BotSessionState;
use crate::transcript_rows::{BotQueuedMessage, BotQueuedMode};
use crate::turns::{BotNoticeKind, BotPeerDirection, BotPeerMessageKind, BotRoutineReportEntry, BotTranscriptEntry};

/// Known Bot activity phases (unknown phases map to `"working"`).
const KNOWN_PHASES: &[&str] = &[
    "preparing",
    "thinking",
    "reading",
    "photo",
    "searching",
    "command",
    "editing",
    "app",
    "helper",
    "computer",
    "remembering",
    "routine",
    "working",
    "writing",
    "waiting",
    "tidying",
    "stopping",
    "resuming",
    "reconnecting",
];

/// Remote Bot activity snapshot (`AidenRemoteBotSessionActivity`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteBotActivity {
    pub phase: String,
    pub started_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
}

/// Remote Bot queued message (`AidenRemoteBotQueuedMessage`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteBotQueuedMessage {
    pub submission_id: String,
    pub mode: String,
    pub text: String,
}

/// Remote Bot approval prompt (`AidenRemoteBotApproval`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteBotApproval {
    pub wait_id: String,
    pub tool_call_id: String,
    pub tool_name: String,
    pub summary: String,
    #[serde(default)]
    pub can_allow: bool,
}

/// Remote Bot handoff card (`AidenRemoteBotHandoff`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteBotHandoff {
    pub wait_id: String,
    pub kind: String,
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default = "default_true")]
    pub takes_note: bool,
    /// An action whose step is on the Bot's own screen on its other Mac (revision 43).
    #[serde(default)]
    pub on_mac: bool,
}

impl RemoteBotHandoff {
    /// The card as a paired host sends it (`AidenRemoteBotHandoff`: the page is `open.url`).
    pub fn from_wire(value: &Value) -> Option<Self> {
        let text = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
        Some(Self {
            wait_id: text("waitId")?,
            kind: text("kind")?,
            action: text("action")?,
            why: text("why"),
            open_url: value.pointer("/open/url").and_then(Value::as_str).map(str::to_owned),
            origin: None,
            target: None,
            takes_note: value.get("takesNote") != Some(&Value::Bool(false)),
            on_mac: value.get("onMac") == Some(&Value::Bool(true)),
        })
    }

    /// An action on the Bot's own browser or computer, here or on its other Mac (`onBotScreen`).
    pub fn on_bot_screen(&self) -> bool {
        self.kind == "action" && (self.target.is_some() || self.on_mac)
    }
}

fn default_true() -> bool {
    true
}

/// Remote Bot access request (`AidenRemoteBotAccessRequest`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteBotAccessRequest {
    pub wait_id: String,
    pub target: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<String>,
    pub why: String,
    pub choices: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_count: Option<usize>,
}

/// Mapped access request (`BotPendingAccessRequest`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotPendingAccessRequest {
    pub bot_id: String,
    pub wait_id: String,
    pub tool_call_id: String,
    pub target: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<String>,
    pub why: String,
    pub choices: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_count: Option<usize>,
}

/// Remote Bot plan step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteBotPlanStep {
    pub text: String,
    pub status: String,
}

/// Remote Bot plan item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteBotPlanItem {
    pub line: String,
    pub details: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<usize>,
}

/// Remote Bot plan payload (`AidenRemoteBotPlan`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteBotPlan {
    pub plan_id: String,
    pub status: String,
    pub title: String,
    pub why: String,
    pub steps: Vec<RemoteBotPlanStep>,
    pub items: Vec<RemoteBotPlanItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
}

/// Mapped Bot plan view (`BotPlanView`) with deterministic FNV-1a revision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotPlanView {
    pub plan_id: String,
    pub bot_id: String,
    pub status: String,
    pub title: String,
    pub why: String,
    pub steps: Vec<RemoteBotPlanStep>,
    pub items: Vec<(String, RemoteBotPlanItem)>,
    pub revision: u32,
    /// When an approved plan ends, in epoch milliseconds.
    pub expires_at: Option<i64>,
    pub from: Option<String>,
}

/// Deterministic 32-bit FNV-1a revision of a remote plan (`remoteBotPlanRevision`).
pub fn remote_bot_plan_view(bot_id: &str, plan: &RemoteBotPlan) -> BotPlanView {
    let shown = serde_json::json!([
        plan.plan_id,
        plan.status,
        plan.title,
        plan.why,
        plan.steps.iter().map(|s| [&s.text, &s.status]).collect::<Vec<_>>(),
        plan.items.iter().map(|i| serde_json::json!([i.line, i.details, i.used, i.max])).collect::<Vec<_>>(),
        plan.expires_at,
        plan.from,
    ])
    .to_string();
    let mut hash: u32 = 0x811c_9dc5;
    for b in shown.bytes() {
        hash ^= u32::from(b);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    BotPlanView {
        plan_id: plan.plan_id.clone(),
        bot_id: bot_id.to_owned(),
        status: plan.status.clone(),
        title: plan.title.clone(),
        why: plan.why.clone(),
        steps: plan.steps.clone(),
        items: plan.items.iter().enumerate().map(|(i, item)| (format!("item-{i}"), item.clone())).collect(),
        revision: hash,
        expires_at: parse_created_at(plan.expires_at.as_deref()),
        from: plan.from.clone(),
    }
}

/// Maps a remote access request (`remoteBotAccessRequest`).
pub fn remote_bot_access_request(bot_id: &str, req: &RemoteBotAccessRequest) -> BotPendingAccessRequest {
    BotPendingAccessRequest {
        bot_id: bot_id.to_owned(),
        wait_id: req.wait_id.clone(),
        tool_call_id: req.wait_id.clone(),
        target: req.target.clone(),
        label: req.label.clone(),
        place: req.place.clone(),
        why: req.why.clone(),
        choices: req.choices.clone(),
        approval_count: req.approval_count,
    }
}

/// Parses a wire `createdAt` (RFC 3339 UTC timestamp, or an epoch-ms string) to milliseconds.
pub fn parse_created_at(value: Option<&str>) -> Option<i64> {
    let raw = value?.trim();
    if raw.is_empty() {
        return None;
    }
    if let Ok(ms) = raw.parse::<i64>() {
        return Some(ms);
    }
    // YYYY-MM-DDTHH:MM:SS(.sss)?Z
    let bytes = raw.as_bytes();
    if bytes.len() < 20 || bytes[4] != b'-' || bytes[7] != b'-' || (bytes[10] != b'T' && bytes[10] != b't') {
        return None;
    }
    let y: i64 = raw[0..4].parse().ok()?;
    let mo: u32 = raw[5..7].parse().ok()?;
    let d: u32 = raw[8..10].parse().ok()?;
    let h: u32 = raw[11..13].parse().ok()?;
    let mi: u32 = raw[14..16].parse().ok()?;
    let s: u32 = raw[17..19].parse().ok()?;
    let frac_part = &raw[19..];
    let millis: i64 = if let Some(frac) = frac_part.strip_prefix('.') {
        let digits: String = frac.chars().take_while(|c| c.is_ascii_digit()).collect();
        let mut padded = digits;
        while padded.len() < 3 {
            padded.push('0');
        }
        padded[..3].parse().unwrap_or(0)
    } else {
        0
    };
    // Days since 1970-01-01 (Howard Hinnant's days-from-civil).
    let y = if mo <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let mp = if mo > 2 { mo as u64 - 3 } else { mo as u64 + 9 };
    let doy = (153 * mp + 2) / 5 + d as u64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe as i64 - 719_468;
    let secs = days * 86_400 + h as i64 * 3_600 + mi as i64 * 60 + s as i64;
    Some(secs * 1_000 + millis)
}

/// Wire entry on `GET /bots/{botId}/session` (`AidenRemoteBotSessionEntry`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RemoteBotSessionEntry {
    Message {
        id: String,
        role: String,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        #[serde(default)]
        interrupted: bool,
        #[serde(rename = "createdAt", default, skip_serializing_if = "Option::is_none")]
        created_at: Option<String>,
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
        #[serde(rename = "createdAt", default, skip_serializing_if = "Option::is_none")]
        created_at: Option<String>,
    },
    ConnectCard {
        id: String,
        #[serde(rename = "pluginId")]
        plugin_id: String,
        name: String,
        reason: String,
        status: String,
    },
    Notice {
        id: String,
        notice: BotNoticeKind,
    },
    FailedTurn {
        id: String,
        #[serde(rename = "retryText", default)]
        retry_text: Option<String>,
        #[serde(rename = "createdAt", default, skip_serializing_if = "Option::is_none")]
        created_at: Option<String>,
    },
    SharedImage {
        id: String,
        name: String,
        #[serde(rename = "mimeType")]
        mime_type: String,
        size: usize,
    },
    MemoryUpdate {
        id: String,
        #[serde(rename = "createdAt", default, skip_serializing_if = "Option::is_none")]
        created_at: Option<String>,
    },
    RoutineProposal {
        id: String,
        #[serde(rename = "proposalId")]
        proposal_id: String,
        name: String,
        prompt: String,
        label: String,
        status: String,
        #[serde(rename = "routineId", default)]
        routine_id: Option<String>,
        #[serde(rename = "createdAt", default, skip_serializing_if = "Option::is_none")]
        created_at: Option<String>,
    },
    /// Entries this Mac does not opt into (e.g. `settings_change`, `skill_proposal`, `lesson`, `memory_tidy`).
    Unshown {
        id: String,
    },
}

impl RemoteBotSessionEntry {
    pub fn id(&self) -> &str {
        match self {
            Self::Message { id, .. }
            | Self::Peer { id, .. }
            | Self::ConnectCard { id, .. }
            | Self::Notice { id, .. }
            | Self::FailedTurn { id, .. }
            | Self::SharedImage { id, .. }
            | Self::MemoryUpdate { id, .. }
            | Self::RoutineProposal { id, .. }
            | Self::Unshown { id } => id,
        }
    }
}

/// Maps one wire entry to a local `BotTranscriptEntry`, or `None` if unshown (`remoteBotTranscriptEntry`).
pub fn remote_bot_transcript_entry(entry: &RemoteBotSessionEntry) -> Option<BotTranscriptEntry> {
    match entry {
        RemoteBotSessionEntry::Peer {
            id,
            exchange_id,
            direction,
            peer_bot_id,
            peer_name,
            message_kind,
            created_at,
        } => Some(BotTranscriptEntry::Peer {
            id: id.clone(),
            exchange_id: exchange_id.clone(),
            direction: *direction,
            peer_bot_id: peer_bot_id.clone(),
            peer_name: peer_name.clone(),
            message_kind: *message_kind,
            at: parse_created_at(created_at.as_deref()),
        }),
        RemoteBotSessionEntry::Message { id, role, text, label, interrupted, created_at } => {
            let at = parse_created_at(created_at.as_deref());
            if let ("assistant", Some(name)) = (role.as_str(), label) {
                let report = BotRoutineReportEntry::from_message(name, text, at);
                Some(BotTranscriptEntry::RoutineReport { id: id.clone(), report })
            } else if role == "assistant" {
                Some(BotTranscriptEntry::Assistant {
                    id: id.clone(),
                    text: text.clone(),
                    tool_calls: Vec::new(),
                    stop_reason: Some(if *interrupted { "aborted" } else { "stop" }.to_owned()),
                    at,
                })
            } else if let Some(lbl) = label {
                Some(BotTranscriptEntry::Routine { id: id.clone(), label: lbl.clone(), text: text.clone(), at })
            } else {
                Some(BotTranscriptEntry::User { id: id.clone(), text: text.clone(), image_count: 0, at })
            }
        }
        RemoteBotSessionEntry::ConnectCard { id, plugin_id, reason, status, .. } => {
            Some(BotTranscriptEntry::ConnectCard {
                id: id.clone(),
                card: serde_json::json!({ "type": "connect_card", "pluginId": plugin_id, "reason": reason, "status": status }),
                at: None,
            })
        }
        RemoteBotSessionEntry::Notice { id, notice } => {
            Some(BotTranscriptEntry::Notice { id: id.clone(), notice: *notice, at: None })
        }
        RemoteBotSessionEntry::FailedTurn { id, retry_text, created_at } => Some(BotTranscriptEntry::FailedTurn {
            id: id.clone(),
            retry_text: retry_text.clone(),
            error_message: None,
            at: parse_created_at(created_at.as_deref()),
        }),
        RemoteBotSessionEntry::SharedImage { id, name, mime_type, size } => Some(BotTranscriptEntry::SharedImage {
            id: id.clone(),
            name: name.clone(),
            mime_type: mime_type.clone(),
            size: *size,
            data: String::new(),
            at: None,
        }),
        RemoteBotSessionEntry::MemoryUpdate { id, created_at } => {
            Some(BotTranscriptEntry::MemoryUpdate { id: id.clone(), at: parse_created_at(created_at.as_deref()) })
        }
        RemoteBotSessionEntry::RoutineProposal {
            id,
            proposal_id,
            name,
            prompt,
            label,
            status,
            routine_id,
            created_at,
        } => Some(BotTranscriptEntry::RoutineProposal {
            id: id.clone(),
            proposal: serde_json::json!({ "proposalId": proposal_id, "name": name, "prompt": prompt, "label": label }),
            status: status.clone(),
            routine_id: routine_id.clone(),
            superseded_by: None,
            at: parse_created_at(created_at.as_deref()),
        }),
        RemoteBotSessionEntry::Unshown { .. } => None,
    }
}

/// Wire snapshot (`AidenRemoteBotSession`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteBotSessionWire {
    pub bot_id: String,
    pub epoch: String,
    pub seq: u64,
    pub state: String,
    /// Only while interrupted: why Resume is refused.
    pub blocked: Option<String>,
    pub entries: Vec<RemoteBotSessionEntry>,
    pub partial: Option<String>,
    pub has_older: bool,
    pub approval: Option<RemoteBotApproval>,
    pub handoff: Option<RemoteBotHandoff>,
    pub access_request: Option<RemoteBotAccessRequest>,
    pub plan: Option<RemoteBotPlan>,
    pub activity: Option<RemoteBotActivity>,
    pub queued: Vec<RemoteBotQueuedMessage>,
    pub question: Option<Value>,
}

fn wire_text(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_owned)
}

/// One optional part of a frame: absent and null both read as none, anything unreadable as an error.
fn wire_part<T: serde::de::DeserializeOwned>(value: &Value, key: &str) -> Option<Option<T>> {
    match value.get(key) {
        None | Some(Value::Null) => Some(None),
        Some(part) => serde_json::from_value(part.clone()).ok().map(Some),
    }
}

fn wire_handoff(value: &Value) -> Option<Option<RemoteBotHandoff>> {
    match value.get("handoff") {
        None | Some(Value::Null) => Some(None),
        Some(handoff) => RemoteBotHandoff::from_wire(handoff).map(Some),
    }
}

fn wire_entry(value: &Value) -> Option<RemoteBotSessionEntry> {
    let kind = value.get("type").and_then(Value::as_str)?;
    if matches!(kind, "settings_change" | "skill_proposal" | "lesson" | "memory_tidy") {
        return Some(RemoteBotSessionEntry::Unshown { id: wire_text(value, "id")? });
    }
    serde_json::from_value(value.clone()).ok()
}

fn wire_entries(value: &Value) -> Option<Vec<RemoteBotSessionEntry>> {
    value.get("entries")?.as_array()?.iter().map(wire_entry).collect()
}

impl RemoteBotSessionWire {
    /// A session as `aiden_remote_proto::bot::session::parse_bot_session` hands it over, or `None`
    /// for one this Mac cannot read.
    pub fn from_wire(value: &Value) -> Option<Self> {
        Some(Self {
            bot_id: wire_text(value, "botId")?,
            epoch: wire_text(value, "epoch")?,
            seq: value.get("seq")?.as_u64()?,
            state: wire_text(value, "state")?,
            blocked: wire_text(value, "blocked"),
            entries: wire_entries(value)?,
            partial: wire_text(value, "partial"),
            has_older: value.get("hasOlder")?.as_bool()?,
            approval: wire_part(value, "approval")?,
            handoff: wire_handoff(value)?,
            access_request: wire_part(value, "accessRequest")?,
            plan: wire_part(value, "plan")?,
            activity: wire_part(value, "activity")?,
            queued: wire_part(value, "queued")?.unwrap_or_default(),
            question: value.get("question").filter(|question| !question.is_null()).cloned(),
        })
    }
}

/// Page of older entries (`RemoteBotSessionEntriesPage`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteBotSessionEntriesPage {
    pub bot_id: String,
    pub epoch: String,
    pub entries: Vec<RemoteBotSessionEntry>,
    pub has_older: bool,
    pub older_cursor: Option<String>,
    pub host_count: Option<usize>,
}

impl RemoteBotSessionEntriesPage {
    /// A page as the host supervisor hands it over, or `None` for one this Mac cannot read.
    pub fn from_wire(value: &Value) -> Option<Self> {
        Some(Self {
            bot_id: wire_text(value, "botId")?,
            epoch: wire_text(value, "epoch")?,
            entries: wire_entries(value)?,
            has_older: value.get("hasOlder")?.as_bool()?,
            older_cursor: wire_text(value, "olderCursor"),
            host_count: value.get("hostCount").and_then(Value::as_u64).and_then(|count| usize::try_from(count).ok()),
        })
    }
}

/// Mapped snapshot inside `RemoteBotSessionView`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteBotLiveSnapshot {
    pub bot_id: String,
    pub epoch: String,
    pub seq: u64,
    pub entries: Vec<BotTranscriptEntry>,
    pub partial: Option<String>,
    pub state: BotSessionState,
    pub activity: Option<RemoteBotActivity>,
    pub queued: Vec<BotQueuedMessage>,
    pub access_request: Option<Arc<BotPendingAccessRequest>>,
    pub plan: Option<Arc<BotPlanView>>,
    pub question: Option<Arc<BotPendingQuestion>>,
}

/// Complete remote Bot session view (`RemoteBotSessionView`).
///
/// Each prompt is shared, so a prompt the host sends again is told apart from the one already
/// answered even when both read the same (`Arc::ptr_eq`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteBotSessionView {
    pub snapshot: RemoteBotLiveSnapshot,
    pub approval: Option<Arc<RemoteBotApproval>>,
    pub handoff: Option<Arc<RemoteBotHandoff>>,
    pub paused: bool,
    pub has_older: bool,
    pub older_cursor: Option<String>,
    pub older_loaded: usize,
    pub older_host_span: usize,
}

fn map_question(bot_id: &str, question: Option<&Value>) -> Option<Arc<BotPendingQuestion>> {
    let mut question: BotPendingQuestion = serde_json::from_value(question?.clone()).ok()?;
    question.bot_id = bot_id.to_owned();
    Some(Arc::new(question))
}

fn map_state(wire_state: &str, blocked: Option<&str>) -> BotSessionState {
    match wire_state {
        "running" => BotSessionState::Running { submission_id: "remote".to_owned() },
        "interrupted" => {
            BotSessionState::Interrupted { submission_id: "remote".to_owned(), blocked: blocked.map(str::to_owned) }
        }
        "needs_model" => BotSessionState::NeedsModel,
        "model_error" => BotSessionState::ModelError { message: String::new() },
        "unavailable" => BotSessionState::Unavailable,
        // "paused" is tracked in `view.paused` and reads as idle for turn state.
        _ => BotSessionState::Idle,
    }
}

fn map_activity(act: Option<&RemoteBotActivity>) -> Option<RemoteBotActivity> {
    let a = act?;
    let phase = if KNOWN_PHASES.contains(&a.phase.as_str()) { a.phase.clone() } else { "working".to_owned() };
    Some(RemoteBotActivity { phase, started_at: a.started_at, app: a.app.clone() })
}

fn map_queued(list: &[RemoteBotQueuedMessage]) -> Vec<BotQueuedMessage> {
    list.iter()
        .map(|m| BotQueuedMessage {
            submission_id: m.submission_id.clone(),
            mode: if m.mode == "steer" { BotQueuedMode::Steer } else { BotQueuedMode::FollowUp },
            text: m.text.clone(),
            image_count: 0,
        })
        .collect()
}

/// Maps wire session to `RemoteBotSessionView` (`remoteBotSessionView`).
pub fn remote_bot_session_view(wire: &RemoteBotSessionWire) -> RemoteBotSessionView {
    let mapped_entries: Vec<BotTranscriptEntry> = wire.entries.iter().filter_map(remote_bot_transcript_entry).collect();
    let older_cursor = if wire.has_older { wire.entries.first().map(|e| e.id().to_owned()) } else { None };
    RemoteBotSessionView {
        snapshot: RemoteBotLiveSnapshot {
            bot_id: wire.bot_id.clone(),
            epoch: wire.epoch.clone(),
            seq: wire.seq,
            entries: mapped_entries,
            partial: wire.partial.as_ref().filter(|s| !s.is_empty()).cloned(),
            state: map_state(&wire.state, wire.blocked.as_deref()),
            activity: map_activity(wire.activity.as_ref()),
            queued: map_queued(&wire.queued),
            access_request: wire.access_request.as_ref().map(|r| Arc::new(remote_bot_access_request(&wire.bot_id, r))),
            plan: wire.plan.as_ref().map(|p| Arc::new(remote_bot_plan_view(&wire.bot_id, p))),
            question: map_question(&wire.bot_id, wire.question.as_ref()),
        },
        approval: wire.approval.clone().map(Arc::new),
        handoff: wire.handoff.clone().map(Arc::new),
        paused: wire.state == "paused",
        has_older: wire.has_older,
        older_cursor,
        older_loaded: 0,
        older_host_span: 0,
    }
}

/// Carries already-loaded older entries across a same-epoch snapshot (`carryOlderRemoteBotEntries`).
pub fn carry_older_remote_bot_entries(
    previous: Option<&RemoteBotSessionView>,
    next: RemoteBotSessionView,
) -> RemoteBotSessionView {
    let Some(prev) = previous else { return next };
    if !next.has_older || prev.snapshot.epoch != next.snapshot.epoch {
        return next;
    }
    let Some(first) = next.snapshot.entries.first() else { return next };
    let Some(index) = prev.snapshot.entries.iter().position(|e| e.id() == first.id()) else { return next };
    if index == 0 {
        return next;
    }
    let mut out = next;
    let mut entries = prev.snapshot.entries[..index].to_vec();
    entries.extend(out.snapshot.entries);
    out.snapshot.entries = entries;
    out.has_older = prev.has_older;
    out.older_cursor = prev.older_cursor.clone();
    out.older_loaded = index;
    out.older_host_span = prev.older_host_span + index.saturating_sub(prev.older_loaded);
    out
}

/// Prepends one page of older entries (`withOlderRemoteBotEntries`).
pub fn with_older_remote_bot_entries(
    view: &RemoteBotSessionView,
    page: &RemoteBotSessionEntriesPage,
) -> RemoteBotSessionView {
    if page.bot_id != view.snapshot.bot_id || page.epoch != view.snapshot.epoch {
        return view.clone();
    }
    let held: HashSet<&str> = view.snapshot.entries.iter().map(BotTranscriptEntry::id).collect();
    let older: Vec<BotTranscriptEntry> =
        page.entries.iter().filter_map(remote_bot_transcript_entry).filter(|e| !held.contains(e.id())).collect();
    let older_count = older.len();
    let mut combined = older;
    combined.extend(view.snapshot.entries.clone());

    let mut out = view.clone();
    out.snapshot.entries = combined;
    out.older_loaded = view.older_loaded + older_count;
    out.older_host_span = view.older_host_span + page.host_count.unwrap_or(page.entries.len());
    out.has_older = page.has_older;
    out.older_cursor = if page.has_older {
        page.older_cursor
            .clone()
            .or_else(|| page.entries.first().map(|e| e.id().to_owned()))
            .or_else(|| view.older_cursor.clone())
    } else {
        None
    };
    out
}

/// Replaces provisional carried entries with freshly re-read pages (`withRereadOlderRemoteBotEntries`).
pub fn with_reread_older_remote_bot_entries(
    view: &RemoteBotSessionView,
    carried: usize,
    snapshot_has_older: bool,
    snapshot_older_cursor: Option<String>,
    pages: Option<&[RemoteBotSessionEntriesPage]>,
) -> RemoteBotSessionView {
    let mut own = view.clone();
    own.snapshot.entries = view.snapshot.entries[carried.min(view.snapshot.entries.len())..].to_vec();
    own.older_loaded = 0;
    own.older_host_span = 0;

    let Some(pages) = pages else {
        own.has_older = snapshot_has_older;
        own.older_cursor = snapshot_older_cursor;
        return own;
    };
    if pages.is_empty() || pages.iter().any(|p| p.bot_id != view.snapshot.bot_id || p.epoch != view.snapshot.epoch) {
        own.has_older = snapshot_has_older;
        own.older_cursor = snapshot_older_cursor;
        return own;
    }

    let reread = pages.iter().fold(own, |acc, page| with_older_remote_bot_entries(&acc, page));
    let kept: HashSet<&str> =
        view.snapshot.entries[..carried.min(view.snapshot.entries.len())].iter().map(BotTranscriptEntry::id).collect();
    let at = reread.snapshot.entries.iter().position(|e| kept.contains(e.id()));
    let Some(at) = at else { return reread };
    if at == 0 {
        return reread;
    }
    let boundary = reread.snapshot.entries[at].id().to_owned();
    let same = view.snapshot.entries.first().is_some_and(|e| e.id() == boundary);
    let mut trimmed = reread.clone();
    trimmed.snapshot.entries = reread.snapshot.entries[at..].to_vec();
    trimmed.has_older = if same { view.has_older } else { true };
    trimmed.older_cursor = if same { view.older_cursor.clone() } else { Some(boundary) };
    trimmed.older_loaded = reread.older_loaded.saturating_sub(at);
    trimmed.older_host_span = view.older_host_span;
    trimmed
}

/// Stream event payload (`AidenRemoteBotSessionEvent`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteBotEventKind {
    Snapshot(Box<RemoteBotSessionWire>),
    Partial(String),
    Entry(RemoteBotSessionEntry),
    State { state: String, blocked: Option<String> },
    Approval(Option<RemoteBotApproval>),
    Question(Option<Value>),
    Handoff(Option<RemoteBotHandoff>),
    AccessRequest(Option<RemoteBotAccessRequest>),
    Plan(Option<RemoteBotPlan>),
    Activity(Option<RemoteBotActivity>),
    Queued(Vec<RemoteBotQueuedMessage>),
    Closed,
    Unshown,
}

impl RemoteBotEventKind {
    /// A `state` frame that blocks nothing.
    pub fn state(state: &str) -> Self {
        Self::State { state: state.to_owned(), blocked: None }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteBotSessionEvent {
    pub bot_id: String,
    pub epoch: String,
    pub seq: u64,
    pub kind: RemoteBotEventKind,
}

impl RemoteBotSessionEvent {
    /// A stream event as `aiden_remote_proto::bot::session::parse_bot_session_event` hands it over.
    /// `None` is one this Mac cannot read: the follower reads the session again
    /// ([`RemoteBotSessionFollower::on_resync`](crate::remote_bot_session_follower::RemoteBotSessionFollower::on_resync)).
    pub fn from_wire(value: &Value) -> Option<Self> {
        let payload = value.get("payload")?;
        let kind = match value.get("type")?.as_str()? {
            "snapshot" => {
                RemoteBotEventKind::Snapshot(Box::new(RemoteBotSessionWire::from_wire(payload.get("session")?)?))
            }
            "partial" => RemoteBotEventKind::Partial(wire_text(payload, "text")?),
            "entry" => RemoteBotEventKind::Entry(wire_entry(payload.get("entry")?)?),
            "state" => RemoteBotEventKind::State {
                state: wire_text(payload, "state")?,
                blocked: wire_text(payload, "blocked"),
            },
            "question" => {
                RemoteBotEventKind::Question(payload.get("question").filter(|question| !question.is_null()).cloned())
            }
            "approval" => RemoteBotEventKind::Approval(wire_part(payload, "approval")?),
            "handoff" => RemoteBotEventKind::Handoff(wire_handoff(payload)?),
            "access_request" => RemoteBotEventKind::AccessRequest(wire_part(payload, "accessRequest")?),
            "plan" => RemoteBotEventKind::Plan(wire_part(payload, "plan")?),
            "activity" => RemoteBotEventKind::Activity(wire_part(payload, "activity")?),
            "queued" => RemoteBotEventKind::Queued(wire_part(payload, "queued")?.unwrap_or_default()),
            "closed" => RemoteBotEventKind::Closed,
            "issues" => RemoteBotEventKind::Unshown,
            _ => return None,
        };
        Some(Self {
            bot_id: wire_text(value, "botId")?,
            epoch: wire_text(value, "epoch")?,
            seq: value.get("seq")?.as_u64()?,
            kind,
        })
    }
}

/// Applies one stream event; returns `None` on epoch mismatch or sequence gap (`applyRemoteBotSessionEvent`).
pub fn apply_remote_bot_session_event(
    view: &RemoteBotSessionView,
    event: &RemoteBotSessionEvent,
) -> Option<RemoteBotSessionView> {
    if event.bot_id != view.snapshot.bot_id {
        return Some(view.clone());
    }
    if let RemoteBotEventKind::Snapshot(wire) = &event.kind {
        return Some(remote_bot_session_view(wire));
    }
    if event.epoch != view.snapshot.epoch {
        return None;
    }
    if event.seq <= view.snapshot.seq {
        return Some(view.clone());
    }
    if event.seq != view.snapshot.seq + 1 {
        return None;
    }
    let mut out = view.clone();
    out.snapshot.seq = event.seq;
    match &event.kind {
        RemoteBotEventKind::Snapshot(_) => unreachable!(),
        RemoteBotEventKind::Partial(text) => {
            out.snapshot.partial = if text.is_empty() { None } else { Some(text.clone()) };
        }
        RemoteBotEventKind::Entry(wire_entry) => {
            if let Some(mapped) = remote_bot_transcript_entry(wire_entry) {
                if let Some(pos) = out.snapshot.entries.iter().position(|e| e.id() == mapped.id()) {
                    out.snapshot.entries[pos] = mapped;
                } else {
                    out.snapshot.entries.push(mapped);
                }
            }
        }
        RemoteBotEventKind::State { state, blocked } => {
            out.snapshot.state = map_state(state, blocked.as_deref());
            out.paused = state == "paused";
        }
        RemoteBotEventKind::Approval(a) => out.approval = a.clone().map(Arc::new),
        RemoteBotEventKind::Question(q) => {
            out.snapshot.question = map_question(&out.snapshot.bot_id, q.as_ref());
        }
        RemoteBotEventKind::Handoff(h) => out.handoff = h.clone().map(Arc::new),
        RemoteBotEventKind::AccessRequest(r) => {
            out.snapshot.access_request =
                r.as_ref().map(|req| Arc::new(remote_bot_access_request(&out.snapshot.bot_id, req)));
        }
        RemoteBotEventKind::Plan(p) => {
            out.snapshot.plan = p.as_ref().map(|plan| Arc::new(remote_bot_plan_view(&out.snapshot.bot_id, plan)));
        }
        RemoteBotEventKind::Activity(a) => out.snapshot.activity = map_activity(a.as_ref()),
        RemoteBotEventKind::Queued(q) => out.snapshot.queued = map_queued(q),
        // The host reopens a closed stream with a fresh snapshot; what this Mac does not draw (Bot
        // issue cards are a phone surface) still counts in the sequence.
        RemoteBotEventKind::Closed | RemoteBotEventKind::Unshown => {}
    }
    Some(out)
}

/// Capability & feature gates (`hostSharesBotSessions`, `hostServesBotHandoffs`, `remoteBotSessionGap`).
pub fn host_shares_bot_sessions(features: &[&str], capabilities: &[&str]) -> bool {
    features.contains(&"bot-durable-session-v1")
        && ["bot:read", "bot:write", "chat:read", "chat:write"].iter().all(|grant| capabilities.contains(grant))
}

pub fn host_serves_bot_handoffs(capabilities: &[&str]) -> bool {
    capabilities.contains(&"bot:handoffs")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteBotSessionGap {
    Repair,
    EnableDurable,
    Update,
}

pub fn remote_bot_session_gap(features: &[&str]) -> RemoteBotSessionGap {
    if features.contains(&"bot-durable-session-v1") {
        RemoteBotSessionGap::Repair
    } else if features.contains(&"bot-delete-v1") {
        RemoteBotSessionGap::EnableDurable
    } else {
        RemoteBotSessionGap::Update
    }
}

pub fn remote_bot_session_gap_description(features: &[&str], host_name: &str) -> String {
    match remote_bot_session_gap(features) {
        RemoteBotSessionGap::Repair => {
            format!(
                "This device can see {host_name}'s Bots but can't chat with them. Pair this device with {host_name} again to update its access."
            )
        }
        RemoteBotSessionGap::EnableDurable => {
            format!(
                "Open this Bot from All Bots to use its chat on {host_name}. To see its full chat here, run “aiden bots enable-durable” on {host_name} and restart the server."
            )
        }
        RemoteBotSessionGap::Update => format!("Update Aiden on {host_name} to chat with its Bots here."),
    }
}
