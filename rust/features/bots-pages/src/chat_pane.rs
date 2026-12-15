//! Local Bot chat pane (`renderer/main/bots/bot-chat-pane.tsx`).
//!
//! Owns the pane's state machine: live snapshot/events (`useBotLive`), optimistic send echoes and
//! idempotent retries, the Needs-you slot, durable Resume receipts and cost consent, approvals and
//! the Always/Auto offers, questions, connect/routine/lesson cards, the single status slot and the
//! status line wording. The Rune view lives in [`crate::chat_pane_view`].

use std::collections::{HashMap, HashSet};

use rune::TextEdit;
use serde::{Deserialize, Serialize};

use crate::activity_steps::bot_phase_word;
use crate::approvals::{
    BotApprovalPrompt, BotApprovalSettled, BotApprovalsState, bot_approval_group_key, group_bot_approval_prompts,
};
use crate::chat_pause::BotSessionState;
use crate::remote_bot_session::{BotPendingAccessRequest, BotPlanView, RemoteBotHandoff};
use crate::transcript_rows::{BotChatActivityLevel, BotQueuedMessage, BotTranscriptRowOptions, bot_transcript_rows};
use crate::turns::BotTranscriptEntry;

pub use crate::chat_pane_view::{bot_chat_pane_view, bot_panel_handoff};

/// The wording the status line uses (`BotChatActivityWording`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotActivityWording {
    #[default]
    Follows,
    Thinking,
}

/// A message just sent, shown at once until the durable projection catches up (`BotPendingSend`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotPendingSend {
    pub request_id: String,
    pub text: String,
    pub seen: HashSet<String>,
    pub at: i64,
    pub queued: bool,
    pub accepted: bool,
}

/// IDs of everything a snapshot shows that a pending send could settle into (`botVisibleSendIds`).
pub fn bot_visible_send_ids(snapshot: &BotLiveSnapshot) -> HashSet<String> {
    let mut ids = HashSet::new();
    for entry in &snapshot.entries {
        if let BotTranscriptEntry::User { id, .. } = entry {
            ids.insert(id.clone());
        }
    }
    for message in &snapshot.queued {
        ids.insert(format!("queued:{}", message.submission_id));
    }
    ids
}

/// Pairs each pending send with what the snapshot now shows for it (`matchBotPendingSends`).
pub fn match_bot_pending_sends(pending: &[BotPendingSend], snapshot: &BotLiveSnapshot) -> HashMap<String, String> {
    let mut matches = HashMap::new();
    if pending.is_empty() {
        return matches;
    }
    let mut arrivals: Vec<(String, String)> = Vec::new();
    for entry in &snapshot.entries {
        if let BotTranscriptEntry::User { id, text, .. } = entry {
            arrivals.push((id.clone(), text.clone()));
        }
    }
    for message in &snapshot.queued {
        arrivals.push((format!("queued:{}", message.submission_id), message.text.clone()));
    }
    let mut taken: HashSet<String> = HashSet::new();
    for send in pending {
        if let Some((id, _)) =
            arrivals.iter().find(|(id, text)| !taken.contains(id) && !send.seen.contains(id) && *text == send.text)
        {
            taken.insert(id.clone());
            matches.insert(send.request_id.clone(), id.clone());
        }
    }
    matches
}

/// Whether the chat draws nothing after this arrival, so the echo below the transcript stands in its place.
pub fn bot_arrival_drawn_last(snapshot: &BotLiveSnapshot, arrival_id: &str) -> bool {
    if let Some(last) = snapshot.queued.last() {
        return arrival_id == format!("queued:{}", last.submission_id);
    }
    let last_entry = snapshot.entries.last().is_some_and(|e| e.id() == arrival_id);
    let partial_empty = snapshot.partial.as_deref().map(str::trim).unwrap_or("").is_empty();
    last_entry && partial_empty
}

/// Drops every pending send the snapshot now shows, except those in `holding` (`settleBotPendingSends`).
pub fn settle_bot_pending_sends(
    pending: &[BotPendingSend],
    snapshot: &BotLiveSnapshot,
    holding: &HashSet<String>,
) -> Vec<BotPendingSend> {
    if pending.is_empty() {
        return Vec::new();
    }
    let matches = match_bot_pending_sends(pending, snapshot);
    pending
        .iter()
        .filter(|send| holding.contains(&send.request_id) || !matches.contains_key(&send.request_id))
        .cloned()
        .collect()
}

/// How long an acknowledged send stays an echo when its entry never shows (`PENDING_SEND_SETTLE_MS`).
pub const PENDING_SEND_SETTLE_MS: i64 = 4_000;
/// Maximum characters in a hand-off note (`BOT_HANDOFF_NOTE_MAX_CHARS`).
pub const BOT_HANDOFF_NOTE_MAX_CHARS: usize = 4_000;
/// The interrupted-turn card's title (`BOT_INTERRUPTED_TEXT`).
pub const BOT_INTERRUPTED_TEXT: &str = "I got interrupted while working on this.";
/// A Bot whose access changed while interrupted (`BOT_ACCESS_CHANGED_TEXT`).
pub const BOT_ACCESS_CHANGED_TEXT: &str = "This Bot's access changed. Review it in Settings.";
/// The unavailable-turn composer notice (`BOT_UNAVAILABLE_LABEL`).
pub const BOT_UNAVAILABLE_LABEL: &str = "Bots are open in another Aiden window.";
/// The failed reply card's title (`BOT_FAILED_TURN_TEXT`).
pub const BOT_FAILED_TURN_TEXT: &str = "I couldn't finish that reply.";
/// The unconfirmed provider charge confirmation description (`BOT_UNKNOWN_COST_CONFIRMATION`).
pub const BOT_UNKNOWN_COST_CONFIRMATION: &str = "The cost of an earlier provider request is unconfirmed. Resuming may incur another charge. Known spending limits still apply.";
/// The composer placeholder while sending is blocked (`READINESS_COMPOSER_PLACEHOLDER`).
pub const READINESS_COMPOSER_PLACEHOLDER: &str = "Can’t send yet";
/// How long a saved Resume can be retried (`recordBotResume`: 23 hours).
pub const BOT_RESUME_MAX_AGE_MS: i64 = 23 * 60 * 60 * 1_000;
/// The notice the Bot needs a model (`BOT_NEEDS_MODEL_LABEL`).
pub const BOT_NEEDS_MODEL_LABEL: &str = "Needs an AI model";

/// One answer option on a Bot question (`AskUserQuestionOptionV1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotAskOption {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// One A–E question (`AskUserQuestionV1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotAskQuestion {
    pub question: String,
    pub header: String,
    #[serde(default)]
    pub multi_select: bool,
    #[serde(default)]
    pub options: Vec<BotAskOption>,
}

/// The question a Bot is waiting on (`BotPendingQuestion`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotPendingQuestion {
    #[serde(default)]
    pub bot_id: String,
    pub wait_id: String,
    pub tool_call_id: String,
    #[serde(default)]
    pub questions: Vec<BotAskQuestion>,
}

/// The step behind the current activity phase (`BotLiveActivityStep`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotActivityStep {
    pub kind: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// What a Bot in a running turn is doing now (`BotLiveActivity`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotLiveActivity {
    pub phase: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    #[serde(rename = "startedAt")]
    pub started_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<BotActivityStep>,
}

/// The full live view of a Bot's conversation (`BotLiveSnapshot`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotLiveSnapshot {
    pub bot_id: String,
    pub epoch: String,
    pub seq: u64,
    pub entries: Vec<BotTranscriptEntry>,
    pub partial: Option<String>,
    pub state: BotSessionState,
    pub question: Option<BotPendingQuestion>,
    pub handoff: Option<RemoteBotHandoff>,
    pub access_request: Option<BotPendingAccessRequest>,
    pub plan: Option<BotPlanView>,
    pub activity: Option<BotLiveActivity>,
    pub queued: Vec<BotQueuedMessage>,
}

impl BotLiveSnapshot {
    pub fn empty(bot_id: &str) -> Self {
        Self {
            bot_id: bot_id.to_owned(),
            epoch: "epoch-1".to_owned(),
            seq: 0,
            entries: Vec::new(),
            partial: None,
            state: BotSessionState::Idle,
            question: None,
            handoff: None,
            access_request: None,
            plan: None,
            activity: None,
            queued: Vec::new(),
        }
    }
}

/// One live stream event (`BotLiveEvent`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotLiveEventKind {
    Entry(BotTranscriptEntry),
    Partial(Option<String>),
    State(BotSessionState),
    Question(Option<BotPendingQuestion>),
    Handoff(Option<RemoteBotHandoff>),
    AccessRequest(Option<BotPendingAccessRequest>),
    Plan(Option<BotPlanView>),
    Activity(Option<BotLiveActivity>),
    Queued(Vec<BotQueuedMessage>),
    Snapshot(Box<BotLiveSnapshot>),
}

/// A live stream event with its Bot, epoch and sequence (`BotLiveEvent`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotLiveEvent {
    pub bot_id: String,
    pub epoch: String,
    pub seq: u64,
    pub kind: BotLiveEventKind,
}

/// How a live event landed on the current snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotLiveApply {
    Applied,
    Ignored,
    /// Another epoch or a sequence gap: re-subscribe for a fresh snapshot.
    Resubscribe,
}

/// Applies one event to a snapshot (`applyBotLiveEvent`); `None` when it cannot be applied.
pub fn apply_bot_live_event(snapshot: &BotLiveSnapshot, event: &BotLiveEvent) -> Option<BotLiveSnapshot> {
    if event.bot_id != snapshot.bot_id {
        return Some(snapshot.clone());
    }
    if let BotLiveEventKind::Snapshot(next) = &event.kind {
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
    let mut out = snapshot.clone();
    out.seq = event.seq;
    match &event.kind {
        BotLiveEventKind::Snapshot(_) => unreachable!(),
        BotLiveEventKind::Entry(entry) => {
            if let Some(pos) = out.entries.iter().position(|e| e.id() == entry.id()) {
                out.entries[pos] = entry.clone();
            } else {
                out.entries.push(entry.clone());
            }
        }
        BotLiveEventKind::Partial(text) => out.partial = text.clone(),
        BotLiveEventKind::State(state) => out.state = state.clone(),
        BotLiveEventKind::Question(q) => out.question = q.clone(),
        BotLiveEventKind::Handoff(h) => out.handoff = h.clone(),
        BotLiveEventKind::AccessRequest(r) => out.access_request = r.clone(),
        BotLiveEventKind::Plan(p) => out.plan = p.clone(),
        BotLiveEventKind::Activity(a) => out.activity = a.clone(),
        BotLiveEventKind::Queued(q) => out.queued = q.clone(),
    }
    Some(out)
}

/// Live avatar pose for the Bot chat header (`useBotAvatarState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BotAvatarPose {
    #[default]
    Idle,
    Working,
    Reading,
    Searching,
    Editing,
    Command,
    Waiting,
    Done,
    Error,
}

impl BotAvatarPose {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Working => "working",
            Self::Reading => "reading",
            Self::Searching => "searching",
            Self::Editing => "editing",
            Self::Command => "command",
            Self::Waiting => "waiting",
            Self::Done => "done",
            Self::Error => "error",
        }
    }
}

/// Priority item in the single Needs-you slot (kept for existing callers).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NeedsYouSlotItem {
    Handoff(RemoteBotHandoff),
    AccessRequest(BotPendingAccessRequest),
    Approval(Vec<BotApprovalPrompt>),
    Issue { id: String, title: String, action_label: String },
    Plan(BotPlanView),
    Question { wait_id: String, prompt: String },
}

/// Approval Auto-mode offer eligibility.
pub fn should_offer_auto_mode(
    approval_mode: &str,
    repeat_count: usize,
    auto_would_judge: bool,
    has_judge_model: bool,
) -> bool {
    approval_mode == "ask" && repeat_count >= 3 && auto_would_judge && has_judge_model
}

/// A saved Resume request awaiting confirmation or retry (`BotResumeAttempt`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotResumeAttempt {
    pub version: u32,
    pub bot_id: String,
    pub submission_id: String,
    pub request_id: String,
    pub acknowledgement: BotResumeAcknowledgement,
    pub created_at: i64,
    pub attempts: u32,
}

/// The Resume acknowledgement body (`BotResumeAcknowledgement`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BotResumeAcknowledgement {
    pub acknowledge_unknown_cost: bool,
    pub expected_submission_id: Option<String>,
    pub expected_cost_receipt_id: Option<String>,
}

impl BotResumeAcknowledgement {
    pub fn ordinary() -> Self {
        Self::default()
    }

    pub fn unknown_cost(expected_submission_id: &str, expected_cost_receipt_id: &str) -> Self {
        Self {
            acknowledge_unknown_cost: true,
            expected_submission_id: Some(expected_submission_id.to_owned()),
            expected_cost_receipt_id: Some(expected_cost_receipt_id.to_owned()),
        }
    }
}

/// The device-local saved Resume journal (`bot-resume-journal.ts`).
#[derive(Debug, Clone, Default)]
pub struct BotResumeJournal {
    pub rows: Vec<BotResumeAttempt>,
    /// Simulates a device whose storage refuses writes (full or off).
    pub storage_failed: bool,
}

impl BotResumeJournal {
    pub fn pending(&self, bot_id: &str) -> Vec<BotResumeAttempt> {
        let mut rows: Vec<BotResumeAttempt> = self.rows.iter().filter(|row| row.bot_id == bot_id).cloned().collect();
        rows.sort_by_key(|row| row.created_at);
        rows
    }

    pub fn can_save(&self) -> bool {
        !self.storage_failed
    }

    /// Records a new attempt (or retries an existing one) (`recordBotResume`).
    pub fn record(&mut self, input: BotResumeAttempt, retry: bool, now: i64) -> Result<BotResumeAttempt, &'static str> {
        if !self.can_save() {
            return Err("This device couldn’t retain the Resume request safely.");
        }
        let previous = self.rows.iter().find(|row| row.request_id == input.request_id).cloned();
        if retry {
            let Some(prev) = &previous else {
                return Err("Confirm the saved Resume request before starting another.");
            };
            if prev.submission_id != input.submission_id || prev.acknowledgement != input.acknowledgement {
                return Err("Confirm the saved Resume request before starting another.");
            }
        } else if !self.pending(&input.bot_id).is_empty() {
            return Err("Confirm the saved Resume request before starting another.");
        }
        if let Some(prev) = &previous
            && (now < prev.created_at || now - prev.created_at >= BOT_RESUME_MAX_AGE_MS)
        {
            return Err(
                "The saved Resume request is too old to retry safely. Its outcome remains unknown; inspect the computer that runs this Bot.",
            );
        }
        let row = BotResumeAttempt {
            version: 1,
            bot_id: input.bot_id,
            submission_id: input.submission_id,
            request_id: input.request_id,
            acknowledgement: input.acknowledgement,
            created_at: previous.as_ref().map_or(now, |p| p.created_at),
            attempts: previous.as_ref().map_or(0, |p| p.attempts) + 1,
        };
        self.rows.retain(|r| r.request_id != row.request_id);
        self.rows.push(row.clone());
        Ok(row)
    }

    /// Removes a confirmed attempt (`settleBotResume`).
    pub fn settle(&mut self, request_id: &str) -> bool {
        let before = self.rows.len();
        self.rows.retain(|row| row.request_id != request_id);
        self.rows.len() < before
    }
}

/// The Bot's execution resume status preflight (`BotExecutionResumeStatus`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BotResumeStatus {
    pub requires_unknown_cost_acknowledgement: bool,
    pub interrupted_submission_id: Option<String>,
    pub cost_receipt_id: Option<String>,
}

/// A hold on a cost consent dialog (`costConsent` in `bot-chat-pane.tsx`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotCostConsent {
    pub bot_id: String,
    pub submission_id: String,
    pub expected_submission_id: String,
    pub expected_cost_receipt_id: String,
}

/// What the host must do after a Resume/Dismiss click or a preflight answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotResumeStep {
    Resume(BotResumeAttempt),
    ResumeStatus { submission_id: String, token: u64, request_id: String },
    None,
}

/// The shared approval status line (`ApprovalStatusLine`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotApprovalStatus {
    Allow { scope: Option<String> },
    Deny,
    Stale,
}

impl BotApprovalStatus {
    pub fn decision_key(&self) -> &'static str {
        match self {
            Self::Allow { .. } => "allow",
            Self::Deny => "deny",
            Self::Stale => "stale",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Allow { scope: Some(s) } if s == "always" => "Always allowed",
            Self::Allow { scope: Some(s) } if s == "workspace" => "Allowed in this workspace",
            Self::Allow { scope: Some(s) } if s == "chat" => "Allowed in this chat",
            Self::Allow { .. } => "Allowed once",
            Self::Deny => "Denied",
            Self::Stale => "No longer active",
        }
    }
}

/// A Bot's spending status against its limit (`SpendingStatusView`).
#[derive(Debug, Clone, PartialEq)]
pub struct BotSpendingStatus {
    pub owner_kind: String,
    pub owner_id: String,
    pub period: String,
    pub limit_usd: f64,
    pub extra_usd: f64,
    pub spent_usd: f64,
    pub state: String,
    pub period_start: Option<i64>,
    pub period_end: Option<i64>,
}

impl BotSpendingStatus {
    pub fn allowed_usd(&self) -> f64 {
        self.limit_usd + self.extra_usd
    }
}

/// `spendingNotice(status, name)`: the one notice for a nearing or reached limit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotSpendingNotice {
    pub title: String,
    pub body: String,
    pub allow_more_label: String,
}

pub fn spending_notice(view: &BotSpendingStatus, name: Option<&str>) -> Option<BotSpendingNotice> {
    if view.state == "under" {
        return None;
    }
    let who = if view.owner_kind == "bot" {
        name.map(str::trim).filter(|s| !s.is_empty()).unwrap_or("This Bot").to_owned()
    } else {
        "This chat".to_owned()
    };
    let allowed = view.allowed_usd();
    let period = if view.period == "month" { " this month" } else { "" };
    let allow_more_label = format!("Allow {} more", crate::spending_section::format_usd(view.limit_usd));
    if view.state == "nearing" {
        return Some(BotSpendingNotice {
            title: format!(
                "{who} has used {} of its {} limit{period}.",
                crate::spending_section::format_usd(view.spent_usd),
                crate::spending_section::format_usd(allowed)
            ),
            body: if view.owner_kind == "bot" {
                format!("{who} stops when it reaches the limit.")
            } else {
                "Replies stop when the chat reaches its limit.".to_owned()
            },
            allow_more_label,
        });
    }
    Some(BotSpendingNotice {
        title: format!("{who} reached its {} spending limit{period}.", crate::spending_section::format_usd(allowed)),
        body: format!(
            "It has spent {}. {allow_more_label} to keep going, or change the limit in Settings.",
            crate::spending_section::format_usd(view.spent_usd)
        ),
        allow_more_label,
    })
}

/// The Bot chat's one status slot (`BotStatusKind` + `BOT_STATUS_PRIORITY`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BotStatusKind {
    ModelError,
    SpendingReached,
    Paused,
    Interrupted,
    UsageLimit,
    SavedResume,
    SpendingNearing,
    Plan,
}

/// Highest first (`BOT_STATUS_PRIORITY`).
pub const BOT_STATUS_PRIORITY: &[BotStatusKind] = &[
    BotStatusKind::ModelError,
    BotStatusKind::SpendingReached,
    BotStatusKind::Paused,
    BotStatusKind::Interrupted,
    BotStatusKind::UsageLimit,
    BotStatusKind::SavedResume,
    BotStatusKind::SpendingNearing,
    BotStatusKind::Plan,
];

/// The one status to show from those that apply (`pickBotStatus`).
pub fn pick_bot_status(applies: &HashSet<BotStatusKind>) -> Option<BotStatusKind> {
    BOT_STATUS_PRIORITY.iter().copied().find(|kind| applies.contains(kind))
}

/// A queued/steered send's mode (`whenBusy`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BusySendMode {
    Steer,
    Queue,
}

/// One answer to a question (`AskUserQuestionResponseV1` answer entry).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotQuestionAnswer {
    pub question_index: usize,
    pub kind: String,
    pub answer: String,
}

/// The question response sent by wait id (`AskUserQuestionResponseV1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotQuestionResponse {
    pub version: u32,
    pub prompt_id: String,
    pub cancelled: bool,
    pub answers: Vec<BotQuestionAnswer>,
}

/// A toast the pane asks to show (`toast.*`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotPaneToast {
    pub kind: String,
    pub message: String,
    pub action_label: Option<String>,
}

/// Edit buffers backing the pane's text fields.
#[derive(Debug, Clone, Default)]
pub struct BotChatPaneEdits {
    pub composer: TextEdit,
    pub question_custom: TextEdit,
}

/// Text a pane field now holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotPaneText {
    Composer(String),
    QuestionCustom(String),
}

/// Actions emitted by the Rune view and handled by [`BotChatPaneState::handle_action`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotChatPaneAction {
    Send,
    Queue,
    Steer,
    Stop,
    Retry { failed_id: String },
    RetrySavedResume { request_id: String },
    Resume,
    Dismiss,
    ConfirmCostConsent,
    CancelCostConsent,
    AnswerApproval { wait_id: String, decision: String, scope: Option<String> },
    ChooseAlways { wait_id: String },
    ToggleApprovalMenu { wait_id: String },
    ToggleAccessMenu,
    ToggleBusyMenu,
    ChooseBusyMode { mode: BusySendMode },
    SwitchToAutoMode,
    OpenApprovalsSettings,
    OpenProviders,
    AnswerAccess { wait_id: String, choice: String },
    AnswerPlan { plan_id: String, decision: String },
    SelectQuestionOption { label: String },
    ToggleQuestionCustom,
    SubmitQuestion,
    NeedsYouNext,
    NeedsYouPrevious,
    Reply { text: String },
    Copy { text: String },
    ToggleMessageMenu { id: Option<String> },
    RemoveQueued { submission_id: String },
    DismissConnection { plugin_id: String },
    Connect { plugin_id: String },
    AddConnection { plugin_id: String },
    RespondProposal { proposal_id: String, decision: String, reason: Option<String> },
    ShowSuggestion { id: String },
    WhyNot { proposal_id: String },
    WhyNotReason { proposal_id: String, reason: String },
    AnswerHandoff { wait_id: String, outcome: String },
    OpenHandoff { wait_id: String },
    TakeHandoff { wait_id: String },
    TogglePanel,
    OpenMemory,
    OpenBotSettings,
    UnpauseBot,
    AllowMore,
    AnswerIssue { issue_id: String, action: serde_json::Value },
    ScrollToBottom,
    Reload,
    ToggleRecap { id: String, open: bool },
    OpenFile { path: String },
    ApprovalShortcutAllow,
    ApprovalShortcutDeny,
}

/// An IPC call the host must make on the pane's behalf.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotChatEffect {
    Send { bot_id: String, text: String, request_id: String, when_busy: Option<BusySendMode>, photos: usize },
    Stop { bot_id: String },
    Resume { bot_id: String, submission_id: String, request_id: String, acknowledgement: BotResumeAcknowledgement },
    ResumeStatus { bot_id: String, submission_id: String, token: u64, request_id: String },
    Dismiss { bot_id: String, request_id: String },
    Approve { bot_id: String, wait_id: String, decision: String, scope: Option<String> },
    AnswerQuestion { bot_id: String, wait_id: String, response: BotQuestionResponse },
    AnswerHandoff { bot_id: String, wait_id: String, outcome: String, note: Option<String> },
    OpenHandoff { bot_id: String, wait_id: String },
    AnswerAccess { bot_id: String, wait_id: String, choice: String },
    RespondPlan { bot_id: String, plan_id: String, decision: String },
    WithdrawQueued { bot_id: String, submission_id: String },
    RespondProposal { bot_id: String, proposal_id: String, decision: String, reason: Option<String> },
    DismissConnection { bot_id: String, plugin_id: String },
    Connect { bot_id: String, plugin_id: String },
    AddConnection { bot_id: String, plugin_id: String },
    SetApprovalMode { mode: String },
    AllowMoreSpending { bot_id: String },
    UnpauseBot { bot_id: String },
    OpenBotSettings { bot_id: String, section: String },
    OpenBotPanel { tab: String, bot_id: String, path: Option<String> },
    OpenSettings { section: String },
    OpenHandoffPage { url: String },
    CopyText { text: String },
    AnswerIssue { bot_id: String, issue_id: String, action: serde_json::Value },
    RunRoutine { bot_id: String, routine_id: String },
    CancelWakeUp { bot_id: String, wake_up_id: String },
    MarkViewed { bot_id: String, reply_at: Option<i64>, last_viewed: bool },
    CopyToClipboard { text: String },
    SubscribeLive { bot_id: String },
}

pub fn json_str(value: &serde_json::Value, key: &str) -> Option<String> {
    value.get(key).and_then(|v| v.as_str()).map(str::to_owned)
}

/// Leftmost path segment (a file name) for a transcript file path.
pub fn file_base_name(path: &str) -> String {
    path.rsplit(['/', '\\']).find(|s| !s.is_empty()).unwrap_or(path).to_owned()
}

/// The host part of an `https://` URL, for "Take control at <host>".
pub fn url_host(url: &str) -> Option<String> {
    let after_scheme = url.split_once("://").map(|(_, rest)| rest).unwrap_or(url);
    let host = after_scheme.split(['/', '?', '#']).next().unwrap_or("");
    if host.is_empty() { None } else { Some(host.to_owned()) }
}

/// `toolLabel(toolName)`: known approval headings, otherwise sentence case.
pub fn tool_label(tool_name: &str) -> String {
    let known = match tool_name {
        "edit_file" => Some("Edit file"),
        "run_command" => Some("Run command"),
        "write_file" => Some("Write file"),
        "read_file" => Some("Read file"),
        "delete_file" => Some("Delete file"),
        "move_file" => Some("Move file"),
        "web_fetch" => Some("Fetch web page"),
        "agent_tool" => Some("Agent tool"),
        "computer_use" => Some("Computer Use"),
        "form_fill" => Some("Form fill"),
        "workspace_artifact" => Some("Artifact"),
        _ => None,
    };
    if let Some(label) = known {
        return label.to_owned();
    }
    let words: Vec<&str> = tool_name.split(['_', '-']).filter(|s| !s.is_empty()).collect();
    if words.is_empty() {
        return "Tool".to_owned();
    }
    let joined = words.join(" ");
    let mut chars = joined.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => joined,
    }
}

/// The Bot approval card's headline (`approvalHeadline`, plain generic cards).
pub fn approval_headline(prompt: &BotApprovalPrompt) -> String {
    format!("Review before {}", tool_label(&prompt.tool_name))
}

/// The approval card's accessible name (`Request from {requester}: {headline}`).
pub fn approval_card_label(requester: &str, prompt: &BotApprovalPrompt) -> String {
    format!("Request from {requester}: {}", approval_headline(prompt))
}

/// `botAlwaysAllowLabel(name)`.
pub fn bot_always_allow_label(name: &str) -> String {
    format!("Always allow for {name}")
}

/// `botReplyQuote(text)`: the message as a quote at the start of the composer.
pub fn bot_reply_quote(text: &str) -> String {
    let body: Vec<String> = text
        .trim()
        .split('\n')
        .map(|line| {
            let line = line.trim_end_matches('\r');
            if line.is_empty() { ">".to_owned() } else { format!("> {line}") }
        })
        .collect();
    format!("{}\n\n", body.join("\n"))
}

/// The Bot routine proposal's "when" label (`botRoutineProposalWhen`).
pub fn proposal_when(proposal: &serde_json::Value) -> String {
    let label = json_str(proposal, "label").unwrap_or_default();
    if proposal.get("trigger").is_some_and(|v| !v.is_null()) {
        return label;
    }
    let Some(tz) = json_str(proposal, "timezone") else { return label };
    if tz.is_empty() {
        return label;
    }
    let name = match tz.as_str() {
        "America/New_York" | "America/Toronto" | "America/Detroit" => "Eastern Time",
        "America/Chicago" | "America/Mexico_City" => "Central Time",
        "America/Denver" | "America/Phoenix" => "Mountain Time",
        "America/Los_Angeles" | "America/Vancouver" => "Pacific Time",
        "UTC" | "Etc/UTC" | "GMT" | "Zulu" | "Universal" => "UTC",
        "Europe/London" => "United Kingdom Time",
        "Europe/Paris" | "Europe/Berlin" | "Europe/Madrid" | "Europe/Rome" => "Central European Time",
        "Asia/Tokyo" => "Japan Standard Time",
        other => other,
    };
    format!("{label} · {name}")
}

pub fn mint_uuid(seq: u64, salt: u64) -> String {
    let mut x = seq.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ salt.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 30;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 31;
    let a = (x as u32) as u64;
    let b = ((x >> 32) & 0xffff) as u16;
    let c = (((x >> 16) & 0x0fff) as u16) | 0x4000;
    let d = (((x >> 44) as u16) & 0x3fff) | 0x8000;
    let e = (x >> 48) ^ (seq.wrapping_mul(0x9E37_79B9) & 0xffff_ffff_ffff);
    format!("{a:08x}-{b:04x}-{c:04x}-{d:04x}-{:012x}", e & 0xffff_ffff_ffff)
}

/// The Bot chat pane state (`BotChatPane`'s hooks, cards and host interactions).
#[derive(Debug, Clone)]
pub struct BotChatPaneState {
    pub bot_id: String,
    pub bot_name: String,
    pub bot_found: bool,
    pub snapshot: Option<BotLiveSnapshot>,
    pub pending_live_events: Vec<BotLiveEvent>,
    pub live_failed: Option<String>,
    pub live_stale: bool,
    pub live_missing: bool,
    pub snapshot_loads: u32,
    pub subscribed: bool,
    pub unsubscribed: bool,
    pub resubscribe_needed: bool,
    pub draft: String,
    pub attached_photos: usize,
    pub attachment_names: Vec<String>,
    pub pending_sends: Vec<BotPendingSend>,
    pub unsettled_send: Option<(String, String, String)>,
    pub morphing: HashSet<String>,
    pub retry_request_ids: HashMap<String, String>,
    pub hidden_failed_turns: HashSet<String>,
    pub retrying: bool,
    pub removing: HashSet<String>,
    pub approvals: BotApprovalsState,
    pub approval_status: Option<BotApprovalStatus>,
    pub answering_approval_waits: HashSet<String>,
    pub approval_errors: HashMap<String, String>,
    pub approval_menu_open: Option<String>,
    pub access_menu_open: bool,
    pub pending_approval_decision: Option<String>,
    pub pending_always_scope: Option<String>,
    pub approval_mode: String,
    pub has_judge_model: bool,
    pub busy_menu_open: bool,
    pub busy_mode: BusySendMode,
    pub saved_resumes: Vec<BotResumeAttempt>,
    pub resume_journal_error: Option<String>,
    pub journal: BotResumeJournal,
    pub interrupted_request_ids: HashMap<String, String>,
    pub hidden_interrupted_submission: Option<String>,
    pub resume_sending: bool,
    pub cost_consent: Option<BotCostConsent>,
    pub visit_token: u64,
    pub visit_active: bool,
    pub resume_status_requests: HashMap<String, (u64, String)>,
    pub handoff_taken: HashSet<String>,
    pub handoff_open_in_flight: bool,
    pub handoff_answer_in_flight: bool,
    pub handoff_note_in_flight: bool,
    pub pending_handoff_answers: HashMap<String, (String, Option<String>)>,
    pub question_choice: Option<String>,
    pub question_custom_open: bool,
    pub question_custom: String,
    pub question_answering: bool,
    pub question_settled: bool,
    pub needs_you_choice: Option<String>,
    pub needs_you_announcement: String,
    pub shown_needs_you_key: Option<String>,
    pub chosen_suggestion: Option<String>,
    pub proposal_why_not: HashMap<String, String>,
    pub proposal_receipts: HashMap<String, (String, Option<String>)>,
    pub proposal_busy: Option<String>,
    pub plan_errors: HashMap<String, String>,
    pub plan_busy: Option<String>,
    pub settled_plan: Option<String>,
    pub access_busy: Option<String>,
    pub access_settled: Option<String>,
    pub connect_busy: Option<String>,
    pub message_menu: Option<String>,
    pub toasts: Vec<BotPaneToast>,
    pub error: Option<String>,
    pub now_ms: i64,
    pub last_viewed_at: Option<i64>,
    pub seen_reply_at: Option<i64>,
    pub show_tool_activity_setting: Option<bool>,
    pub stored_chat_activity_level: BotChatActivityLevel,
    pub other_bot_detailed: bool,
    pub wording: BotActivityWording,
    pub panel_open: bool,
    pub panel_floating: bool,
    pub panel_tab: String,
    pub last_progress_at: i64,
    pub last_activity_phase: Option<String>,
    pub last_activity_seq: u64,
    pub avatar_pose: BotAvatarPose,
    pub stopping_requested: bool,
    pub approval_mode_changed: Option<String>,
    pub spending: Option<BotSpendingStatus>,
    pub spending_refetch_after: Option<i64>,
    pub allow_more_in_flight: bool,
    pub sequence_counter: u64,
    pub scroll_height: f32,
    pub scroll_viewport: f32,
    pub scroll_top: f32,
    pub scroll_follow: bool,
    pub scroll_user_intent: bool,
    pub has_messages: bool,
    pub recap_open: HashMap<String, bool>,
}

impl Default for BotChatPaneState {
    fn default() -> Self {
        Self {
            bot_id: String::new(),
            bot_name: String::new(),
            bot_found: true,
            snapshot: None,
            pending_live_events: Vec::new(),
            live_failed: None,
            live_stale: false,
            live_missing: false,
            snapshot_loads: 0,
            subscribed: false,
            unsubscribed: false,
            resubscribe_needed: false,
            draft: String::new(),
            attached_photos: 0,
            attachment_names: Vec::new(),
            pending_sends: Vec::new(),
            unsettled_send: None,
            morphing: HashSet::new(),
            retry_request_ids: HashMap::new(),
            hidden_failed_turns: HashSet::new(),
            retrying: false,
            removing: HashSet::new(),
            approvals: BotApprovalsState::default(),
            approval_status: None,
            answering_approval_waits: HashSet::new(),
            approval_errors: HashMap::new(),
            approval_menu_open: None,
            access_menu_open: false,
            pending_approval_decision: None,
            pending_always_scope: None,
            approval_mode: "ask".to_owned(),
            has_judge_model: false,
            busy_menu_open: false,
            busy_mode: BusySendMode::Queue,
            saved_resumes: Vec::new(),
            resume_journal_error: None,
            journal: BotResumeJournal::default(),
            interrupted_request_ids: HashMap::new(),
            hidden_interrupted_submission: None,
            resume_sending: false,
            cost_consent: None,
            visit_token: 0,
            visit_active: true,
            resume_status_requests: HashMap::new(),
            handoff_taken: HashSet::new(),
            handoff_open_in_flight: false,
            handoff_answer_in_flight: false,
            handoff_note_in_flight: false,
            pending_handoff_answers: HashMap::new(),
            question_choice: None,
            question_custom_open: false,
            question_custom: String::new(),
            question_answering: false,
            question_settled: false,
            needs_you_choice: None,
            needs_you_announcement: String::new(),
            shown_needs_you_key: None,
            chosen_suggestion: None,
            proposal_why_not: HashMap::new(),
            proposal_receipts: HashMap::new(),
            proposal_busy: None,
            plan_errors: HashMap::new(),
            plan_busy: None,
            settled_plan: None,
            access_busy: None,
            access_settled: None,
            connect_busy: None,
            message_menu: None,
            toasts: Vec::new(),
            error: None,
            now_ms: 0,
            last_viewed_at: None,
            seen_reply_at: None,
            show_tool_activity_setting: None,
            stored_chat_activity_level: BotChatActivityLevel::Quiet,
            other_bot_detailed: false,
            wording: BotActivityWording::Follows,
            panel_open: false,
            panel_floating: true,
            panel_tab: String::new(),
            last_progress_at: 0,
            last_activity_phase: None,
            last_activity_seq: 0,
            avatar_pose: BotAvatarPose::Idle,
            stopping_requested: false,
            approval_mode_changed: None,
            spending: None,
            spending_refetch_after: None,
            allow_more_in_flight: false,
            sequence_counter: 0,
            scroll_height: 0.0,
            scroll_viewport: 0.0,
            scroll_top: 0.0,
            scroll_follow: true,
            scroll_user_intent: false,
            has_messages: false,
            recap_open: HashMap::new(),
        }
    }
}

fn resume_effect(attempt: &BotResumeAttempt) -> BotChatEffect {
    BotChatEffect::Resume {
        bot_id: attempt.bot_id.clone(),
        submission_id: attempt.submission_id.clone(),
        request_id: attempt.request_id.clone(),
        acknowledgement: attempt.acknowledgement.clone(),
    }
}

impl BotChatPaneState {
    pub fn next_request_id(&mut self, prefix: &str) -> String {
        self.sequence_counter += 1;
        if prefix == "uuid" {
            mint_uuid(self.sequence_counter, 0x51A7)
        } else {
            format!("{prefix}-{}", self.sequence_counter)
        }
    }

    pub fn mint_uuid(&mut self) -> String {
        self.sequence_counter += 1;
        mint_uuid(self.sequence_counter, 0xA11D)
    }

    pub fn snapshot(&self) -> Option<&BotLiveSnapshot> {
        self.snapshot.as_ref()
    }

    pub fn session_state(&self) -> BotSessionState {
        self.snapshot.as_ref().map(|s| s.state.clone()).unwrap_or_default()
    }

    pub fn state_kind(&self) -> &'static str {
        self.session_state().kind()
    }

    pub fn is_running(&self) -> bool {
        self.session_state().is_running()
    }

    pub fn entries(&self) -> &[BotTranscriptEntry] {
        self.snapshot.as_ref().map(|s| s.entries.as_slice()).unwrap_or(&[])
    }

    pub fn on_mount(&mut self, now_ms: i64) {
        self.now_ms = now_ms;
        self.subscribed = true;
        if self.snapshot_loads == 0 {
            self.snapshot_loads = 1;
        }
        if self.approvals.bot_id() != Some(self.bot_id.as_str()) {
            self.approvals = BotApprovalsState::new(Some(self.bot_id.clone()));
        }
        self.live_failed = None;
        self.begin_visit();
        self.refresh_saved_resumes();
        self.sync_avatar_pose();
        self.resolve_needs_you();
        if self.bot_found {
            let reply_at = self.bot_last_reply_at();
            self.seen_reply_at = reply_at;
            self.last_viewed_at = Some(now_ms);
        }
    }

    pub fn begin_subscribe(&mut self) {
        self.snapshot_loads += 1;
        self.subscribed = true;
        self.live_failed = None;
    }

    pub fn on_snapshot(&mut self, snapshot: BotLiveSnapshot) {
        self.live_failed = None;
        self.resubscribe_needed = false;
        self.has_messages = !snapshot.entries.is_empty();
        let buffered = std::mem::take(&mut self.pending_live_events);
        let mut current = snapshot;
        for event in buffered {
            if let Some(next) = apply_bot_live_event(&current, &event) {
                current = next;
            }
        }
        self.snapshot = Some(current);
        self.resolve_needs_you();
        self.sync_avatar_pose();
        self.settle_pending_sends_now();
        self.sync_interrupted_visibility();
        self.sync_saved_resumes();
        let reply_at = self.bot_last_reply_at();
        if let Some(s) = &self.snapshot {
            if s.seq != self.last_activity_seq {
                self.last_progress_at = self.now_ms;
                self.last_activity_seq = s.seq;
            }
            self.last_activity_phase = s.activity.as_ref().map(|a| a.phase.clone());
        }
        if self.bot_found {
            if let Some(at) = reply_at
                && self.seen_reply_at.is_none_or(|seen| at > seen)
            {
                self.seen_reply_at = Some(at);
            }
            self.last_viewed_at = Some(self.now_ms);
        }
    }

    pub fn on_live_failed(&mut self, error: impl Into<String>) {
        let msg = error.into();
        if msg.contains("no longer exists") || msg.contains("not found") {
            self.bot_found = false;
        }
        self.live_failed = Some(msg);
    }

    pub fn on_live_gone(&mut self) {
        self.live_missing = true;
    }

    pub fn on_live_event(&mut self, event: &BotLiveEvent) -> BotLiveApply {
        let Some(snapshot) = self.snapshot.clone() else {
            if event.bot_id == self.bot_id {
                self.pending_live_events.push(event.clone());
            }
            return BotLiveApply::Ignored;
        };
        match apply_bot_live_event(&snapshot, event) {
            Some(next) => {
                self.snapshot = Some(next);
                if event.seq > 0 {
                    self.last_progress_at = self.now_ms;
                    self.last_activity_seq = event.seq;
                }
                self.sync_avatar_pose();
                self.settle_pending_sends_now();
                self.sync_interrupted_visibility();
                if matches!(event.kind, BotLiveEventKind::State(_)) {
                    self.sync_saved_resumes();
                }
                if matches!(event.kind, BotLiveEventKind::Question(None)) {
                    self.question_settled = false;
                    self.question_choice = None;
                    self.question_custom_open = false;
                    self.question_custom.clear();
                }
                if let BotLiveEventKind::Entry(entry) = &event.kind
                    && let BotTranscriptEntry::RoutineProposal { proposal, status, routine_id, .. } = entry
                    && let Some(pid) = json_str(proposal, "proposalId")
                    && status != "pending"
                {
                    self.proposal_receipts.insert(pid, (status.clone(), routine_id.clone()));
                }
                if matches!(event.kind, BotLiveEventKind::AccessRequest(_)) {
                    self.access_settled = None;
                }
                if matches!(event.kind, BotLiveEventKind::Plan(_)) {
                    self.settled_plan = None;
                }
                self.resolve_needs_you();
                let reply_at = self.bot_last_reply_at();
                if self.bot_found {
                    if let Some(at) = reply_at
                        && self.seen_reply_at.is_none_or(|seen| at > seen)
                    {
                        self.seen_reply_at = Some(at);
                    }
                    if matches!(event.kind, BotLiveEventKind::Entry(_)) {
                        self.last_viewed_at = Some(self.now_ms);
                    }
                }
                BotLiveApply::Applied
            }
            None => {
                self.resubscribe_needed = true;
                BotLiveApply::Resubscribe
            }
        }
    }

    fn settle_pending_sends_now(&mut self) {
        let Some(snapshot) = &self.snapshot else { return };
        let next = settle_bot_pending_sends(&self.pending_sends, snapshot, &self.morphing);
        if next.len() != self.pending_sends.len() {
            self.pending_sends = next;
        }
    }

    fn sync_interrupted_visibility(&mut self) {
        let state = self.session_state();
        if let Some(hidden) = self.hidden_interrupted_submission.clone()
            && (!matches!(&state, BotSessionState::Interrupted { submission_id, .. } if *submission_id == hidden))
        {
            self.hidden_interrupted_submission = None;
        }
    }

    /// The Bot's newest person-facing reply time (`botLastReplyAt`).
    pub fn bot_last_reply_at(&self) -> Option<i64> {
        for entry in self.entries().iter().rev() {
            if let BotTranscriptEntry::Assistant { text, at: Some(at), .. } = entry
                && !text.trim().is_empty()
            {
                return Some(*at);
            }
        }
        None
    }

    pub fn last_turn_end(&self) -> Option<&'static str> {
        match self.entries().last() {
            Some(BotTranscriptEntry::FailedTurn { .. }) => Some("failed"),
            Some(BotTranscriptEntry::Assistant { stop_reason: Some(reason), .. }) if reason == "aborted" => {
                Some("stopped")
            }
            Some(BotTranscriptEntry::ToolResult {
                status: crate::activity_steps::BotToolResultStatus::Stopped,
                ..
            }) => Some("stopped"),
            _ => None,
        }
    }

    fn sync_avatar_pose(&mut self) {
        let state = self.session_state();
        let phase = self.snapshot.as_ref().and_then(|s| s.activity.as_ref()).map(|a| a.phase.as_str());
        let awaiting = !self.approvals.prompts().is_empty()
            || self.snapshot().is_some_and(|s| {
                s.question.is_some()
                    || s.handoff.is_some()
                    || s.access_request.is_some()
                    || s.plan.as_ref().is_some_and(|p| p.status == "pending")
            });
        let pose = if awaiting || phase == Some("waiting") {
            BotAvatarPose::Waiting
        } else if state.is_running() {
            match phase {
                Some("reading") => BotAvatarPose::Reading,
                Some("searching") => BotAvatarPose::Searching,
                Some("editing") => BotAvatarPose::Editing,
                Some("command") | Some("computer") => BotAvatarPose::Command,
                _ => BotAvatarPose::Working,
            }
        } else {
            let end = self.last_turn_end();
            let previous = self.avatar_pose;
            if end == Some("failed") {
                BotAvatarPose::Error
            } else if end == Some("stopped")
                || matches!(previous, BotAvatarPose::Idle | BotAvatarPose::Done | BotAvatarPose::Error)
            {
                BotAvatarPose::Idle
            } else {
                BotAvatarPose::Done
            }
        };
        self.avatar_pose = pose;
    }

    // ---- Status / derived -----------------------------------------------------------------

    pub fn chat_activity(&self) -> (BotChatActivityLevel, BotActivityWording) {
        let show = self.show_tool_activity_setting.unwrap_or_else(|| {
            self.stored_chat_activity_level == BotChatActivityLevel::Detailed || self.other_bot_detailed
        });
        let level = if show { BotChatActivityLevel::Detailed } else { BotChatActivityLevel::Quiet };
        (level, self.wording)
    }

    pub fn reply_streaming(&self) -> bool {
        let Some(s) = &self.snapshot else { return false };
        let running = s.state.is_running();
        let partial_nonempty = s.partial.as_deref().map(str::trim).is_some_and(|p| !p.is_empty());
        let phase = s.activity.as_ref().map(|a| a.phase.as_str());
        let has_step = s.activity.as_ref().is_some_and(|a| a.step.is_some());
        running && partial_nonempty && matches!(phase, Some("writing") | Some("thinking")) && !has_step
    }

    pub fn shown_sends(&self) -> Vec<BotPendingSend> {
        let Some(snapshot) = &self.snapshot else { return self.pending_sends.clone() };
        let send_arrivals = match_bot_pending_sends(&self.pending_sends, snapshot);
        let held_ids = self.held_arrival_ids();
        self.pending_sends
            .iter()
            .filter(|send| match send_arrivals.get(&send.request_id) {
                None => true,
                Some(arrival_id) => held_ids.contains(arrival_id),
            })
            .cloned()
            .collect()
    }

    pub fn held_arrival_ids(&self) -> HashSet<String> {
        let Some(snapshot) = &self.snapshot else { return HashSet::new() };
        let send_arrivals = match_bot_pending_sends(&self.pending_sends, snapshot);
        send_arrivals
            .iter()
            .filter(|(request_id, arrival_id)| {
                self.morphing.contains(*request_id) && bot_arrival_drawn_last(snapshot, arrival_id)
            })
            .map(|(_, arrival_id)| arrival_id.clone())
            .collect()
    }

    pub fn starting_turn_at(&self) -> Option<i64> {
        if self.is_running() {
            return None;
        }
        let snapshot = self.snapshot()?;
        if snapshot.question.is_some()
            || snapshot.handoff.is_some()
            || snapshot.plan.as_ref().is_some_and(|p| p.status == "pending")
        {
            return None;
        }
        self.shown_sends().into_iter().find(|s| !s.queued).map(|s| s.at)
    }

    pub fn status_activity(&self) -> Option<BotLiveActivity> {
        if let Some(snapshot) = &self.snapshot
            && let Some(activity) = &snapshot.activity
            && !self.reply_streaming()
        {
            return Some(activity.clone());
        }
        self.starting_turn_at().map(|at| BotLiveActivity {
            phase: "preparing".to_owned(),
            app: None,
            started_at: at,
            step: None,
        })
    }

    pub fn status_word(&self, phase: &str) -> String {
        let keeps = matches!(phase, "waiting" | "stopping" | "reconnecting");
        let shown = if self.wording == BotActivityWording::Thinking && !keeps { "thinking" } else { phase };
        match shown {
            "preparing" => "Getting ready".to_owned(),
            "thinking" => "Thinking".to_owned(),
            "writing" => "Writing".to_owned(),
            "tidying" => "Tidying up its notes".to_owned(),
            "stopping" => "Stopping".to_owned(),
            "resuming" => "Picking up where it left off".to_owned(),
            "reconnecting" => "Reconnecting to your computer".to_owned(),
            "reading" => "Reading".to_owned(),
            "photo" => "Looking at your photo".to_owned(),
            "searching" => "Searching the web".to_owned(),
            "command" => "Running a command".to_owned(),
            "editing" => "Editing files".to_owned(),
            "app" => "Using an app".to_owned(),
            "helper" => "Asking a helper".to_owned(),
            "computer" => "Using your Mac".to_owned(),
            "remembering" => "Remembering".to_owned(),
            "routine" => "Setting up a routine".to_owned(),
            "working" => "Working".to_owned(),
            "waiting" => "Waiting for you".to_owned(),
            other => {
                use crate::activity_steps::BotToolPhase;
                let kind = match other {
                    "reading" => BotToolPhase::Reading,
                    "photo" => BotToolPhase::Photo,
                    "searching" => BotToolPhase::Searching,
                    "command" => BotToolPhase::Command,
                    "editing" => BotToolPhase::Editing,
                    "app" => BotToolPhase::App,
                    "helper" => BotToolPhase::Helper,
                    "computer" => BotToolPhase::Computer,
                    "remembering" => BotToolPhase::Remembering,
                    "routine" => BotToolPhase::Routine,
                    "waiting" => BotToolPhase::Waiting,
                    _ => BotToolPhase::Working,
                };
                bot_phase_word(kind, None)
            }
        }
    }

    pub fn status_speech(&self, activity: &BotLiveActivity) -> String {
        let word = self.status_word(&activity.phase);
        let detail = if self.wording == BotActivityWording::Follows && word != "Thinking" {
            activity.step.as_ref().and_then(|s| s.detail.clone())
        } else {
            None
        };
        match detail {
            Some(detail) => format!("{word}, {detail}"),
            None => word,
        }
    }

    pub fn elapsed_label(&self, started_at: i64) -> Option<String> {
        let elapsed = self.now_ms - started_at;
        if elapsed < 20_000 {
            return None;
        }
        Some(crate::activity_steps::bot_duration_label(elapsed.max(0) as u64))
    }

    pub fn pending_plan(&self) -> Option<&BotPlanView> {
        self.snapshot.as_ref().and_then(|s| s.plan.as_ref()).filter(|p| p.status == "pending")
    }

    pub fn plan(&self) -> Option<&BotPlanView> {
        self.snapshot.as_ref().and_then(|s| s.plan.as_ref())
    }

    pub fn handoff(&self) -> Option<&RemoteBotHandoff> {
        self.snapshot.as_ref().and_then(|s| s.handoff.as_ref())
    }

    pub fn access_request(&self) -> Option<&BotPendingAccessRequest> {
        self.snapshot.as_ref().and_then(|s| s.access_request.as_ref())
    }

    pub fn question(&self) -> Option<&BotPendingQuestion> {
        self.snapshot.as_ref().and_then(|s| s.question.as_ref())
    }

    pub fn handoff_takes_note(handoff: &RemoteBotHandoff) -> bool {
        handoff.takes_note
    }

    pub fn note_refused(&self) -> bool {
        let Some(h) = self.handoff() else { return false };
        h.kind == "sign_in" || !Self::handoff_takes_note(h)
    }

    pub fn sign_in_waits(&self) -> bool {
        self.handoff().is_some_and(|h| h.kind == "sign_in")
    }

    pub fn spending_reached_title(&self) -> Option<String> {
        let status = self.spending.as_ref()?;
        if status.state != "reached" {
            return None;
        }
        spending_notice(status, Some(&self.bot_name)).map(|n| n.title)
    }

    pub fn spending_notice(&self) -> Option<BotSpendingNotice> {
        spending_notice(self.spending.as_ref()?, Some(&self.bot_name))
    }

    pub fn slot_keys(&self) -> Vec<(String, u8)> {
        let mut items: Vec<(String, u8)> = Vec::new();
        if let Some(h) = self.handoff() {
            items.push((format!("handoff:{}", h.wait_id), 0));
        }
        for group in group_bot_approval_prompts(self.approvals.prompts()) {
            if let Some(first) = group.first() {
                items.push((format!("approval:{}", bot_approval_group_key(first)), 1));
            }
        }
        if let Some(acc) = self.access_request() {
            items.push((format!("access:{}", acc.wait_id), 2));
        }
        if let Some(plan) = self.plan()
            && plan.status == "pending"
        {
            items.push((format!("plan:{}:{}", plan.plan_id, plan.revision), 3));
        }
        for entry in self.entries() {
            if let BotTranscriptEntry::SettingsChange { id, change, status, .. } = entry {
                let mode = json_str(change, "mode").unwrap_or_default();
                if mode == "held" && status == "pending" {
                    let change_id = json_str(change, "changeId").unwrap_or_else(|| id.clone());
                    items.push((format!("change:{change_id}"), 4));
                }
            }
        }
        for entry in self.entries() {
            if let BotTranscriptEntry::Issue { id, issue, status, .. } = entry
                && status == "open"
            {
                let issue_id = json_str(issue, "id").unwrap_or_else(|| id.clone());
                items.push((format!("issue:{issue_id}"), 5));
            }
        }
        if let Some(q) = self.question() {
            items.push((format!("question:{}", q.wait_id), 6));
        }
        items.sort_by_key(|(_, order)| *order);
        items
    }

    pub fn resolve_needs_you(&mut self) {
        let ordered = self.slot_keys();
        let found = self.needs_you_choice.as_ref().and_then(|chosen| ordered.iter().position(|(key, _)| key == chosen));
        let index = found.unwrap_or(0);
        let current = ordered.get(index).map(|(key, _)| key.clone());
        if current.is_some() && self.needs_you_choice != current {
            self.needs_you_choice = current.clone();
        }
        if current.is_none() {
            self.needs_you_choice = None;
        }
        if current != self.shown_needs_you_key {
            self.shown_needs_you_key = current;
            self.needs_you_announcement = if ordered.len() > 1 {
                match &self.needs_you_choice {
                    Some(_) => format!("Needs you, {} of {}", index + 1, ordered.len()),
                    None => String::new(),
                }
            } else {
                String::new()
            };
        }
    }

    pub fn needs_you_position(&self) -> Option<(usize, usize)> {
        let ordered = self.slot_keys();
        if ordered.len() <= 1 {
            return None;
        }
        let index = self
            .needs_you_choice
            .as_ref()
            .and_then(|chosen| ordered.iter().position(|(key, _)| key == chosen))
            .unwrap_or(0);
        Some((index, ordered.len()))
    }

    pub fn current_needs_you_key(&self) -> Option<String> {
        let ordered = self.slot_keys();
        let index = self
            .needs_you_choice
            .as_ref()
            .and_then(|chosen| ordered.iter().position(|(key, _)| key == chosen))
            .unwrap_or(0);
        ordered.get(index).map(|(key, _)| key.clone())
    }

    pub fn active_needs_you(&self) -> Option<NeedsYouSlotItem> {
        if let Some((wait_id, prompt)) = self.question_pair()
            && !self.question_custom.is_empty()
        {
            return Some(NeedsYouSlotItem::Question { wait_id, prompt });
        }
        if let Some(h) = self.handoff() {
            return Some(NeedsYouSlotItem::Handoff(h.clone()));
        }
        if let Some(acc) = self.access_request() {
            return Some(NeedsYouSlotItem::AccessRequest(acc.clone()));
        }
        if let Some(first) = group_bot_approval_prompts(self.approvals.prompts()).into_iter().next() {
            return Some(NeedsYouSlotItem::Approval(first));
        }
        if let Some((id, title, action_label)) = self.open_issue() {
            return Some(NeedsYouSlotItem::Issue { id, title, action_label });
        }
        if let Some(plan) = self.plan()
            && plan.status == "pending"
        {
            return Some(NeedsYouSlotItem::Plan(plan.clone()));
        }
        self.question_pair().map(|(wait_id, prompt)| NeedsYouSlotItem::Question { wait_id, prompt })
    }

    fn question_pair(&self) -> Option<(String, String)> {
        let q = self.question()?;
        let prompt = q.questions.first().map(|qq| qq.question.clone()).unwrap_or_default();
        Some((q.wait_id.clone(), prompt))
    }

    pub fn open_issue(&self) -> Option<(String, String, String)> {
        for entry in self.entries() {
            if let BotTranscriptEntry::Issue { id, issue, status, .. } = entry
                && status == "open"
            {
                let issue_id = json_str(issue, "id").unwrap_or_else(|| id.clone());
                let title = json_str(issue, "title").unwrap_or_default();
                let action_label = issue
                    .get("actions")
                    .and_then(|a| a.as_array())
                    .and_then(|a| a.first())
                    .map(|a| {
                        let kind = json_str(a, "kind").unwrap_or_default();
                        match kind.as_str() {
                            "resume_routine" => "Resume routine".to_owned(),
                            "sign_in" => "Sign in".to_owned(),
                            "open_chat" => "Open chat".to_owned(),
                            other => {
                                let mut chars = other.replace('_', " ").chars().collect::<Vec<_>>();
                                if let Some(c) = chars.first_mut() {
                                    *c = c.to_ascii_uppercase();
                                }
                                chars.into_iter().collect()
                            }
                        }
                    })
                    .unwrap_or_else(|| "Open".to_owned());
                return Some((issue_id, title, action_label));
            }
        }
        None
    }

    pub fn issue_action(&self, issue_id: &str) -> Option<serde_json::Value> {
        for entry in self.entries() {
            if let BotTranscriptEntry::Issue { id, issue, status, .. } = entry
                && status == "open"
            {
                let this_id = json_str(issue, "id").unwrap_or_else(|| id.clone());
                if this_id == issue_id {
                    return issue.get("actions").and_then(|a| a.as_array()).and_then(|a| a.first()).cloned();
                }
            }
        }
        None
    }

    pub fn composer_gated(&self) -> bool {
        self.composer_blocked()
    }

    pub fn composer_blocked(&self) -> bool {
        let state = self.session_state();
        if self.pending_plan().is_some() {
            return true;
        }
        if self.note_refused() {
            return true;
        }
        if self.question().is_some() && !self.question_on_show() {
            return true;
        }
        if self.spending_reached_title().is_some() {
            return true;
        }
        matches!(state, BotSessionState::Unavailable | BotSessionState::Paused { .. })
    }

    pub fn question_on_show(&self) -> bool {
        self.current_needs_you_key().is_some_and(|k| k.starts_with("question:"))
    }

    pub fn question_elsewhere(&self) -> bool {
        self.question().is_some() && !self.question_on_show()
    }

    pub fn composer_readiness_message(&self) -> Option<String> {
        if self.pending_plan().is_some() {
            return Some(if self.current_needs_you_key().is_some_and(|k| k.starts_with("plan:")) {
                "Answer the plan above, then send a message.".to_owned()
            } else {
                "Answer the plan under Needs you, then send a message.".to_owned()
            });
        }
        if self.question_elsewhere() {
            let count = self.slot_keys().len();
            return Some(format!("Answer {}’s question first. It’s {count} of {count} above.", self.bot_name));
        }
        let state = self.session_state();
        if matches!(state, BotSessionState::Unavailable) {
            return Some(BOT_UNAVAILABLE_LABEL.to_owned());
        }
        if matches!(state, BotSessionState::Paused { .. }) {
            return Some(format!("{} is paused.", self.bot_name));
        }
        if self.sign_in_waits() {
            return Some(format!("Sign in for {} with Take control above, then choose I’m done.", self.bot_name));
        }
        if self.note_refused() {
            return Some(format!(
                "Enter it yourself, then choose I’m done above. This card takes no note, so a password or code never reaches {}.",
                self.bot_name
            ));
        }
        self.spending_reached_title()
    }

    pub fn composer_placeholder(&self) -> String {
        if !self.composer_blocked() {
            return if self.handoff().is_some() && !self.note_refused() {
                "Add a note and send to mark it done".to_owned()
            } else {
                format!("Message {}", self.bot_name)
            };
        }
        match self.composer_readiness_message() {
            None => "Choose a chat model to start".to_owned(),
            Some(msg) => {
                if msg.trim_end().ends_with('…') {
                    "One moment…".to_owned()
                } else {
                    READINESS_COMPOSER_PLACEHOLDER.to_owned()
                }
            }
        }
    }

    pub fn attach_photo(&mut self, name: &str) {
        self.attached_photos += 1;
        self.attachment_names.push(name.to_owned());
    }

    pub fn clear_attachments(&mut self) {
        self.attached_photos = 0;
        self.attachment_names.clear();
    }

    // ---- Scrolling (the transcript follow rule) --------------------------------------------

    pub fn set_scroll_viewport(&mut self, height: f32, viewport: f32, top: f32) {
        self.scroll_height = height;
        self.scroll_viewport = viewport;
        self.scroll_top = top.clamp(0.0, (height - viewport).max(0.0));
        self.scroll_follow = self.scroll_top >= (height - viewport).max(0.0) - 1.0;
    }

    fn max_scroll_top(&self) -> f32 {
        (self.scroll_height - self.scroll_viewport).max(0.0)
    }

    /// The person scrolled the transcript (wheel or scrollbar).
    pub fn user_scroll_to(&mut self, top: f32) {
        self.scroll_top = top.clamp(0.0, self.max_scroll_top());
        self.scroll_follow = self.scroll_top >= self.max_scroll_top() - 1.0;
        self.scroll_user_intent = true;
    }

    /// After content grew (or a new partial arrived), follow the bottom only when the person was following.
    pub fn content_changed(&mut self) {
        if self.scroll_follow {
            self.scroll_top = self.max_scroll_top();
        }
    }

    pub fn scroll_to_bottom(&mut self) {
        self.scroll_top = self.max_scroll_top();
        self.scroll_follow = true;
        self.scroll_user_intent = false;
    }

    // ---- Send flow ------------------------------------------------------------------------

    pub fn send(&mut self, when_busy: Option<BusySendMode>) -> Result<(String, Option<BotChatEffect>), String> {
        if self.composer_blocked() {
            return Err("Composer is blocked.".to_owned());
        }
        if let Some(handoff) = self.handoff().cloned() {
            let draft = self.draft.clone();
            return self.answer_handoff_with_note(&handoff, &draft);
        }
        let text = self.draft.clone();
        if text.trim().is_empty() && self.attached_photos == 0 {
            return Err("Empty message.".to_owned());
        }
        let identity = format!("photos:{}:{}", self.attached_photos, self.attachment_names.join("|"));
        let request_id = match &self.unsettled_send {
            Some((prev_text, prev_identity, prev_id)) if *prev_text == text && *prev_identity == identity => {
                prev_id.clone()
            }
            _ => self.next_request_id("uuid"),
        };
        self.unsettled_send = None;
        let queued = self.is_running() && when_busy != Some(BusySendMode::Steer);
        let seen = self.snapshot.as_ref().map(bot_visible_send_ids).unwrap_or_default();
        let echo = BotPendingSend {
            request_id: request_id.clone(),
            text: text.clone(),
            seen,
            at: self.now_ms,
            queued,
            accepted: false,
        };
        self.pending_sends.retain(|s| s.request_id != request_id);
        self.pending_sends.push(echo);
        self.draft.clear();
        let photos = self.attached_photos;
        self.clear_attachments();
        self.error = None;
        self.content_changed();
        let effect = BotChatEffect::Send {
            bot_id: self.bot_id.clone(),
            text,
            request_id: request_id.clone(),
            when_busy,
            photos,
        };
        Ok((request_id, Some(effect)))
    }

    pub fn on_send_ack(&mut self, request_id: &str) {
        if let Some(send) = self.pending_sends.iter_mut().find(|s| s.request_id == request_id) {
            send.accepted = true;
        }
    }

    pub fn on_send_failed(&mut self, request_id: &str, message: &str) {
        if let Some(send) = self.pending_sends.iter().find(|s| s.request_id == request_id).cloned() {
            self.pending_sends.retain(|s| s.request_id != request_id);
            self.morphing.remove(request_id);
            self.draft = send.text.clone();
            self.unsettled_send = Some((send.text, "photos:0:".to_owned(), request_id.to_owned()));
        }
        self.error = Some(message.to_owned());
        self.toasts.push(BotPaneToast { kind: "error".to_owned(), message: message.to_owned(), action_label: None });
    }

    pub fn settle_echo_later(&mut self, request_id: &str) {
        if let Some(send) = self.pending_sends.iter_mut().find(|s| s.request_id == request_id) {
            send.accepted = true;
        }
    }

    pub fn drop_echo(&mut self, request_id: &str) {
        self.pending_sends.retain(|s| s.request_id != request_id);
    }

    pub fn begin_morph(&mut self, request_id: &str) {
        self.morphing.insert(request_id.to_owned());
    }

    pub fn end_morph(&mut self, request_id: &str) {
        self.morphing.remove(request_id);
        self.settle_pending_sends_now();
    }

    pub fn answer_handoff_with_note(
        &mut self,
        handoff: &RemoteBotHandoff,
        text: &str,
    ) -> Result<(String, Option<BotChatEffect>), String> {
        if handoff.kind == "sign_in" {
            return Err(format!("Sign in for {} with Take control above, then choose I’m done.", self.bot_name));
        }
        if !Self::handoff_takes_note(handoff) {
            return Err(format!(
                "Enter it yourself, then choose I’m done above. This card takes no note, so a password or code never reaches {}.",
                self.bot_name
            ));
        }
        if self.attached_photos > 0 {
            return Err("Send photos after you answer the card.".to_owned());
        }
        let note = text.trim();
        if note.chars().count() > BOT_HANDOFF_NOTE_MAX_CHARS {
            return Err(format!("Keep the note under {} characters.", BOT_HANDOFF_NOTE_MAX_CHARS));
        }
        if self.handoff_note_in_flight || self.handoff_answer_in_flight {
            return Err("Your answer to this card is still on its way.".to_owned());
        }
        self.handoff_note_in_flight = true;
        let note_value = if note.is_empty() { None } else { Some(note.to_owned()) };
        let request_id = format!("handoff-note:{}", handoff.wait_id);
        let effect = BotChatEffect::AnswerHandoff {
            bot_id: self.bot_id.clone(),
            wait_id: handoff.wait_id.clone(),
            outcome: "done".to_owned(),
            note: note_value,
        };
        Ok((request_id, Some(effect)))
    }

    pub fn on_handoff_answer(
        &mut self,
        wait_id: &str,
        outcome: &str,
        note: Option<&str>,
        answered: bool,
        error: Option<&str>,
    ) {
        self.handoff_answer_in_flight = false;
        self.handoff_note_in_flight = false;
        self.pending_handoff_answers.remove(wait_id);
        if let Some(err) = error {
            self.toasts.push(BotPaneToast { kind: "error".to_owned(), message: err.to_owned(), action_label: None });
            return;
        }
        if answered {
            if outcome == "done" && note.is_some() {
                self.draft.clear();
            }
        } else {
            self.toasts.push(BotPaneToast {
                kind: "error".to_owned(),
                message: "That card was already answered or closed.".to_owned(),
                action_label: None,
            });
        }
    }

    pub fn on_handoff_open(&mut self, wait_id: &str, opened: &str, error: Option<&str>) {
        self.handoff_open_in_flight = false;
        if let Some(err) = error {
            self.toasts.push(BotPaneToast { kind: "error".to_owned(), message: err.to_owned(), action_label: None });
            return;
        }
        if opened == "none" {
            let sign_in = self.handoff().is_some_and(|h| h.kind == "sign_in");
            let message =
                if sign_in { "Aiden couldn’t open the sign-in page." } else { "Aiden couldn’t open that page." };
            self.toasts.push(BotPaneToast {
                kind: "error".to_owned(),
                message: message.to_owned(),
                action_label: None,
            });
            return;
        }
        if let Some(handoff) = self.handoff() {
            let on_screen = handoff.kind == "sign_in" || handoff.target.is_some();
            if on_screen {
                if opened == "browser" {
                    self.panel_open = true;
                    self.panel_tab = "browser".to_owned();
                } else if opened == "computer" {
                    self.panel_open = true;
                    self.panel_tab = "computer".to_owned();
                }
            }
        }
        let _ = wait_id;
    }

    pub fn handoff_actions_busy(&self) -> bool {
        self.handoff_open_in_flight || self.handoff_answer_in_flight || self.handoff_note_in_flight
    }

    // ---- Retry failed turn ----------------------------------------------------------------

    pub fn retry_failed(&mut self, failed_id: &str) -> Result<Option<BotChatEffect>, String> {
        if self.retrying {
            return Ok(None);
        }
        let text = self
            .entries()
            .iter()
            .find_map(|e| match e {
                BotTranscriptEntry::FailedTurn { id, retry_text, .. } if id == failed_id => retry_text.clone(),
                _ => None,
            })
            .ok_or_else(|| "No retry text.".to_owned())?;
        let request_id = if let Some(existing) = self.retry_request_ids.get(failed_id) {
            existing.clone()
        } else {
            let id = self.next_request_id("uuid");
            self.retry_request_ids.insert(failed_id.to_owned(), id.clone());
            id
        };
        self.retrying = true;
        self.hidden_failed_turns.insert(failed_id.to_owned());
        self.echo_send(&request_id, &text, false);
        Ok(Some(BotChatEffect::Send { bot_id: self.bot_id.clone(), text, request_id, when_busy: None, photos: 0 }))
    }

    fn echo_send(&mut self, request_id: &str, text: &str, queued: bool) {
        let seen = self.snapshot.as_ref().map(bot_visible_send_ids).unwrap_or_default();
        self.pending_sends.retain(|s| s.request_id != request_id);
        self.pending_sends.push(BotPendingSend {
            request_id: request_id.to_owned(),
            text: text.to_owned(),
            seen,
            at: self.now_ms,
            queued,
            accepted: false,
        });
    }

    pub fn on_retry_ack(&mut self, request_id: &str) {
        self.retrying = false;
        self.on_send_ack(request_id);
    }

    pub fn on_retry_failed(&mut self, failed_id: &str, request_id: &str, message: &str) {
        self.retrying = false;
        self.drop_echo(request_id);
        self.hidden_failed_turns.remove(failed_id);
        self.error = Some(message.to_owned());
        self.toasts.push(BotPaneToast { kind: "error".to_owned(), message: message.to_owned(), action_label: None });
    }

    // ---- Queue withdraw -------------------------------------------------------------------

    pub fn on_withdraw_queued(&mut self, submission_id: &str, result: Result<String, String>) {
        self.removing.remove(submission_id);
        match result {
            Ok(outcome) if outcome == "started" => {
                self.toasts.push(BotPaneToast {
                    kind: "info".to_owned(),
                    message: "That message already started, so it stays.".to_owned(),
                    action_label: None,
                });
            }
            Ok(_) => {
                if let Some(snapshot) = &mut self.snapshot {
                    snapshot.queued.retain(|q| q.submission_id != submission_id);
                }
            }
            Err(err) => {
                self.toasts.push(BotPaneToast { kind: "error".to_owned(), message: err, action_label: None });
            }
        }
    }

    // ---- Interrupted Resume / Dismiss -----------------------------------------------------

    pub fn begin_visit(&mut self) {
        self.visit_token += 1;
        self.visit_active = true;
        self.cost_consent = None;
        self.hidden_interrupted_submission = None;
        self.resume_sending = false;
    }

    pub fn visit(&mut self, active: bool) {
        self.visit_active = active;
        self.cost_consent = None;
        self.hidden_interrupted_submission = None;
        self.resume_sending = false;
        self.resume_status_requests.clear();
    }

    pub fn on_window_blur(&mut self) {
        self.visit(false);
    }

    pub fn on_window_focus(&mut self) {
        self.visit(true);
    }

    pub fn on_leave(&mut self) {
        self.visit_active = false;
        self.visit_token += 1;
        self.resume_status_requests.clear();
        if self.bot_found {
            self.last_viewed_at = Some(self.now_ms);
        }
    }

    pub fn refresh_saved_resumes(&mut self) {
        self.saved_resumes = self.journal.pending(&self.bot_id);
        self.resume_journal_error =
            if self.journal.can_save() { None } else { Some("Saved Resume requests need review.".to_owned()) };
    }

    fn sync_saved_resumes(&mut self) {
        self.saved_resumes = self.journal.pending(&self.bot_id);
    }

    fn interrupted_request_id(&mut self, action: &str, submission_id: &str) -> String {
        let key = format!("{action}:{submission_id}");
        if let Some(existing) = self.interrupted_request_ids.get(&key) {
            return existing.clone();
        }
        let minted = self.mint_uuid();
        self.interrupted_request_ids.insert(key, minted.clone());
        minted
    }

    fn perform_resume_record(
        &mut self,
        submission_id: &str,
        request_id: &str,
        acknowledgement: BotResumeAcknowledgement,
        retry: bool,
    ) -> Result<BotResumeAttempt, String> {
        let input = BotResumeAttempt {
            version: 1,
            bot_id: self.bot_id.clone(),
            submission_id: submission_id.to_owned(),
            request_id: request_id.to_owned(),
            acknowledgement,
            created_at: self.now_ms,
            attempts: 1,
        };
        let recorded = self.journal.record(input, retry, self.now_ms).map_err(|e| e.to_owned())?;
        self.saved_resumes = self.journal.pending(&self.bot_id);
        Ok(recorded)
    }

    pub fn resume_clicked(&mut self) -> Result<BotResumeStep, String> {
        if !self.session_state().is_interrupted()
            || self.hidden_interrupted_submission.is_some()
            || self.resume_sending
            || !self.visit_active
        {
            return Ok(BotResumeStep::None);
        }
        let submission_id = self.session_state().interrupted_submission_id().unwrap_or_default().to_owned();
        if let Some(pending) = self.journal.pending(&self.bot_id).into_iter().next() {
            return self.perform_resume_pending(&pending, true);
        }
        self.resume_sending = true;
        self.hidden_interrupted_submission = Some(submission_id.clone());
        let request_id = self.mint_uuid();
        let token = self.visit_token;
        self.resume_status_requests.insert(submission_id.clone(), (token, request_id.clone()));
        Ok(BotResumeStep::ResumeStatus { submission_id, token, request_id })
    }

    fn perform_resume_pending(&mut self, pending: &BotResumeAttempt, retry: bool) -> Result<BotResumeStep, String> {
        let attempt = self.perform_resume_record(
            &pending.submission_id,
            &pending.request_id,
            pending.acknowledgement.clone(),
            retry,
        )?;
        self.resume_sending = true;
        self.hidden_interrupted_submission = Some(attempt.submission_id.clone());
        Ok(BotResumeStep::Resume(attempt))
    }

    pub fn retry_saved_resume(&mut self, request_id: &str) -> Result<BotResumeStep, String> {
        if self.resume_sending {
            return Ok(BotResumeStep::None);
        }
        let Some(pending) = self.journal.pending(&self.bot_id).into_iter().find(|r| r.request_id == request_id) else {
            return Ok(BotResumeStep::None);
        };
        match self.perform_resume_pending(&pending, true) {
            Ok(step) => Ok(step),
            Err(err) => {
                self.error = Some(err);
                Ok(BotResumeStep::None)
            }
        }
    }

    pub fn on_resume_status(
        &mut self,
        submission_id: &str,
        token: u64,
        _request_id: &str,
        status: Result<BotResumeStatus, String>,
    ) -> Result<BotResumeStep, String> {
        let entry = self.resume_status_requests.get(submission_id).cloned();
        if entry.is_none() {
            return Ok(BotResumeStep::None);
        }
        self.resume_status_requests.remove(submission_id);
        if !self.visit_active || token != self.visit_token {
            self.resume_sending = false;
            return Ok(BotResumeStep::None);
        }
        let status = match status {
            Ok(status) => status,
            Err(err) => {
                self.resume_sending = false;
                self.hidden_interrupted_submission = None;
                return Err(err);
            }
        };
        let latest = self.snapshot.clone();
        let state_ok = latest.as_ref().is_some_and(|s| {
            s.state.kind() == "interrupted"
                && s.state.interrupted_submission_id() == Some(submission_id)
                && status.interrupted_submission_id.as_deref().is_none_or(|id| id == submission_id)
        });
        if !state_ok {
            self.resume_sending = false;
            self.hidden_interrupted_submission = None;
            return Err("This Bot’s interrupted work changed. Review its current state before resuming.".to_owned());
        }
        if status.requires_unknown_cost_acknowledgement {
            let (Some(expected_submission_id), Some(expected_cost_receipt_id)) =
                (status.interrupted_submission_id.clone(), status.cost_receipt_id.clone())
            else {
                self.resume_sending = false;
                self.hidden_interrupted_submission = None;
                return Err("The interrupted work needs a fresh confirmation.".to_owned());
            };
            self.resume_sending = false;
            self.hidden_interrupted_submission = None;
            self.cost_consent = Some(BotCostConsent {
                bot_id: self.bot_id.clone(),
                submission_id: submission_id.to_owned(),
                expected_submission_id,
                expected_cost_receipt_id,
            });
            return Ok(BotResumeStep::None);
        }
        match self.answer_interrupted_resume(false, None, None) {
            Ok(step) => Ok(step),
            Err(err) => {
                self.resume_sending = false;
                self.hidden_interrupted_submission = None;
                Err(err)
            }
        }
    }

    fn answer_interrupted_resume(
        &mut self,
        acknowledge_unknown_cost: bool,
        expected_submission_id: Option<&str>,
        expected_cost_receipt_id: Option<&str>,
    ) -> Result<BotResumeStep, String> {
        let state = self.session_state();
        let Some(submission_id) = state.interrupted_submission_id().map(str::to_owned) else {
            return Ok(BotResumeStep::None);
        };
        let acknowledgement = if acknowledge_unknown_cost {
            let (Some(expected), Some(receipt)) = (expected_submission_id, expected_cost_receipt_id) else {
                return Err("The interrupted work needs a fresh confirmation.".to_owned());
            };
            BotResumeAcknowledgement::unknown_cost(expected, receipt)
        } else {
            BotResumeAcknowledgement::ordinary()
        };
        let request_id = self.mint_uuid();
        let attempt = self.perform_resume_record(&submission_id, &request_id, acknowledgement, false)?;
        self.resume_sending = true;
        self.hidden_interrupted_submission = Some(submission_id);
        Ok(BotResumeStep::Resume(attempt))
    }

    pub fn confirm_cost_consent(&mut self) -> Result<BotResumeStep, String> {
        let Some(consent) = self.cost_consent.take() else {
            return Ok(BotResumeStep::None);
        };
        let state = self.session_state();
        let still_same = consent.bot_id == self.bot_id
            && matches!(&state, BotSessionState::Interrupted { submission_id, .. } if *submission_id == consent.submission_id);
        if !still_same {
            return Ok(BotResumeStep::None);
        }
        match self.answer_interrupted_resume(
            true,
            Some(&consent.expected_submission_id),
            Some(&consent.expected_cost_receipt_id),
        ) {
            Ok(step) => Ok(step),
            Err(err) => {
                self.resume_sending = false;
                self.hidden_interrupted_submission = None;
                Err(err)
            }
        }
    }

    pub fn cancel_cost_consent(&mut self) {
        self.cost_consent = None;
    }

    pub fn on_resume_result(
        &mut self,
        request_id: &str,
        outcome: Result<BotSessionState, String>,
        snapshot_state_changed: bool,
    ) {
        match outcome {
            Ok(state) => {
                let valid = matches!(
                    state,
                    BotSessionState::Idle
                        | BotSessionState::Running { .. }
                        | BotSessionState::Interrupted { .. }
                        | BotSessionState::NeedsModel
                        | BotSessionState::ModelError { .. }
                        | BotSessionState::Unavailable
                        | BotSessionState::Paused { .. }
                );
                if !valid {
                    self.resume_sending = false;
                    self.hidden_interrupted_submission = None;
                    self.toasts.push(BotPaneToast {
                        kind: "error".to_owned(),
                        message: "The computer did not confirm the Resume request.".to_owned(),
                        action_label: None,
                    });
                    return;
                }
                self.journal.settle(request_id);
                self.saved_resumes = self.journal.pending(&self.bot_id);
                self.resume_sending = false;
                let latest_state = self.session_state();
                let show_card = matches!(state, BotSessionState::Interrupted { .. })
                    || snapshot_state_changed && latest_state.is_interrupted();
                if show_card {
                    self.hidden_interrupted_submission = None;
                } else {
                    if let Some(snapshot) = &mut self.snapshot {
                        snapshot.state = state;
                    }
                    self.hidden_interrupted_submission = None;
                }
            }
            Err(err) => {
                self.resume_sending = false;
                self.hidden_interrupted_submission = None;
                self.toasts.push(BotPaneToast { kind: "error".to_owned(), message: err, action_label: None });
            }
        }
    }

    pub fn dismiss_clicked(&mut self) -> Result<BotChatEffect, &'static str> {
        let state = self.session_state();
        let Some(submission_id) = state.interrupted_submission_id().map(str::to_owned) else {
            return Err("Not interrupted.");
        };
        if self.hidden_interrupted_submission.is_some() || self.resume_sending {
            return Err("Already answering.");
        }
        self.hidden_interrupted_submission = Some(submission_id.clone());
        let request_id = self.interrupted_request_id("dismiss", &submission_id);
        Ok(BotChatEffect::Dismiss { bot_id: self.bot_id.clone(), request_id })
    }

    pub fn on_dismiss_result(
        &mut self,
        request_id: &str,
        outcome: Result<BotSessionState, String>,
        snapshot_state_changed: bool,
    ) {
        let keys: Vec<String> =
            self.interrupted_request_ids.iter().filter(|(_, v)| *v == request_id).map(|(k, _)| k.clone()).collect();
        for key in keys {
            self.interrupted_request_ids.remove(&key);
        }
        match outcome {
            Ok(state) => {
                if matches!(state, BotSessionState::Interrupted { .. }) || snapshot_state_changed {
                    self.hidden_interrupted_submission = None;
                }
            }
            Err(err) => {
                self.hidden_interrupted_submission = None;
                self.toasts.push(BotPaneToast { kind: "error".to_owned(), message: err, action_label: None });
            }
        }
    }

    // ---- Approvals ------------------------------------------------------------------------

    pub fn approval_groups(&self) -> Vec<Vec<BotApprovalPrompt>> {
        group_bot_approval_prompts(self.approvals.prompts())
    }

    pub fn on_approval_prompt(&mut self, prompt: BotApprovalPrompt) {
        self.approvals.on_approval(prompt);
        self.sync_avatar_pose();
        self.resolve_needs_you();
    }

    pub fn on_approval_settled(&mut self, wait_id: &str) {
        let settled = BotApprovalSettled { bot_id: self.bot_id.clone(), wait_id: wait_id.to_owned() };
        let was_shown = self.approvals.on_settled(&settled);
        if was_shown && !self.answering_approval_waits.contains(wait_id) {
            self.approval_status = Some(BotApprovalStatus::Stale);
        }
        self.sync_avatar_pose();
        self.resolve_needs_you();
    }

    pub fn begin_approval_answer(&mut self, wait_ids: &[String], decision: &str, scope: Option<String>) {
        for id in wait_ids {
            self.answering_approval_waits.insert(id.clone());
            self.approval_errors.remove(id);
        }
        self.pending_approval_decision = Some(decision.to_owned());
        self.pending_always_scope = scope;
    }

    pub fn on_approve_results(&mut self, wait_ids: &[String], results: Vec<Result<bool, String>>) {
        for id in wait_ids {
            self.answering_approval_waits.remove(id);
        }
        let decided_at = |i: usize| results.get(i).is_some_and(|r| matches!(r, Ok(true)));
        if !(0..wait_ids.len()).any(decided_at) {
            let failed = results.iter().find_map(|r| r.as_ref().err().cloned());
            let message = failed.unwrap_or_else(|| "That approval was already answered or closed.".to_owned());
            if let Some(first) = wait_ids.first() {
                self.approval_errors.insert(first.clone(), message);
            }
            self.pending_approval_decision = None;
            self.pending_always_scope = None;
            return;
        }
        let decision = self.pending_approval_decision.take().unwrap_or_else(|| "allow".to_owned());
        let scope = self.pending_always_scope.take();
        for (i, wait_id) in wait_ids.iter().enumerate() {
            if decided_at(i) {
                self.approvals.remove(wait_id);
            }
        }
        let always = scope.as_deref() == Some("always") && decided_at(0);
        if decision == "deny" {
            self.approval_status = Some(BotApprovalStatus::Deny);
        } else {
            self.approval_status =
                Some(BotApprovalStatus::Allow { scope: if always { Some("always".to_owned()) } else { None } });
            if always {
                self.toasts.push(BotPaneToast {
                    kind: "success".to_owned(),
                    message: "Always allow requested.".to_owned(),
                    action_label: Some("Manage".to_owned()),
                });
            }
        }
        self.sync_avatar_pose();
        self.resolve_needs_you();
    }

    // ---- Cards: access / plan / question / proposals / connections -------------------------

    pub fn on_access_answer(&mut self, _wait_id: &str, result: Result<bool, String>) {
        self.access_busy = None;
        match result {
            Ok(true) => {}
            Ok(false) => {
                self.toasts.push(BotPaneToast {
                    kind: "error".to_owned(),
                    message: "That card was already answered or closed.".to_owned(),
                    action_label: None,
                });
            }
            Err(err) => {
                self.toasts.push(BotPaneToast { kind: "error".to_owned(), message: err, action_label: None });
            }
        }
    }

    pub fn on_plan_answer(&mut self, plan_id: &str, decision: &str, result: Result<String, String>) {
        self.plan_busy = None;
        match result {
            Ok(status) if status == "done" || status == "accepted" => {
                self.plan_errors.remove(plan_id);
                if decision != "stop" {
                    self.settled_plan = Some(format!("{plan_id}:{decision}"));
                }
            }
            Ok(_) => {
                self.plan_errors.insert(plan_id.to_owned(), "That plan was already answered or closed.".to_owned());
            }
            Err(err) => {
                self.plan_errors.insert(plan_id.to_owned(), err);
            }
        }
    }

    pub fn on_question_answer(&mut self, answered: bool, error: Option<String>) {
        self.question_answering = false;
        if let Some(err) = error {
            self.toasts.push(BotPaneToast { kind: "error".to_owned(), message: err, action_label: None });
            return;
        }
        if !answered {
            self.toasts.push(BotPaneToast {
                kind: "error".to_owned(),
                message: "That question was already answered or closed.".to_owned(),
                action_label: None,
            });
        } else {
            self.question_settled = true;
            self.question_choice = None;
            self.question_custom_open = false;
            self.question_custom.clear();
        }
    }

    pub fn on_connection_result(&mut self, result: Result<(), String>) {
        self.connect_busy = None;
        if let Err(err) = result {
            self.toasts.push(BotPaneToast { kind: "error".to_owned(), message: err, action_label: None });
        }
    }

    pub fn on_proposal_result(
        &mut self,
        proposal_id: &str,
        decision: &str,
        reason: Option<&str>,
        status: Option<String>,
        routine_id: Option<String>,
        error: Option<String>,
    ) {
        self.proposal_busy = None;
        if let Some(err) = error {
            self.toasts.push(BotPaneToast { kind: "error".to_owned(), message: err, action_label: None });
            return;
        }
        if let Some(status) = status {
            self.proposal_receipts.insert(proposal_id.to_owned(), (status.clone(), routine_id));
            if decision == "dismiss" {
                if reason.is_some() {
                    self.proposal_why_not.insert(proposal_id.to_owned(), "given".to_owned());
                } else if status == "dismissed" {
                    self.proposal_why_not.insert(proposal_id.to_owned(), "offered".to_owned());
                }
            }
        }
    }

    pub fn on_proposal_why_not(&mut self, proposal_id: &str, result: Result<String, String>) {
        self.proposal_busy = None;
        match result {
            Ok(_) => {
                self.proposal_why_not.insert(proposal_id.to_owned(), "given".to_owned());
            }
            Err(err) => {
                self.proposal_why_not.insert(proposal_id.to_owned(), "asking".to_owned());
                self.toasts.push(BotPaneToast { kind: "error".to_owned(), message: err, action_label: None });
            }
        }
    }

    // ---- Status slot ----------------------------------------------------------------------

    pub fn status_card(&self) -> Option<BotStatusKind> {
        let state = self.session_state();
        let mut applies = HashSet::new();
        if matches!(state, BotSessionState::ModelError { .. }) {
            applies.insert(BotStatusKind::ModelError);
        }
        if self.spending.as_ref().is_some_and(|s| s.state == "reached") {
            applies.insert(BotStatusKind::SpendingReached);
        }
        if matches!(state, BotSessionState::Paused { .. }) {
            applies.insert(BotStatusKind::Paused);
        }
        let hidden = self.hidden_interrupted_submission.as_deref() == state.interrupted_submission_id();
        if matches!(state, BotSessionState::Interrupted { .. }) && !hidden && self.starting_turn_at().is_none() {
            applies.insert(BotStatusKind::Interrupted);
        }
        if !self.saved_resumes.is_empty() {
            applies.insert(BotStatusKind::SavedResume);
        }
        if self.spending.as_ref().is_some_and(|s| s.state == "nearing") {
            applies.insert(BotStatusKind::SpendingNearing);
        }
        if self.plan().is_some_and(|p| p.status != "pending") {
            applies.insert(BotStatusKind::Plan);
        }
        pick_bot_status(&applies)
    }

    pub fn on_spending_status(&mut self, status: Option<BotSpendingStatus>) {
        self.spending_refetch_after = status.as_ref().and_then(|s| s.period_end);
        if status.as_ref().is_some_and(|s| s.state != "reached") {
            self.allow_more_in_flight = false;
        }
        self.spending = status;
    }

    pub fn spending_refetch_due(&self) -> bool {
        self.spending_refetch_after.is_some_and(|end| self.now_ms >= end)
    }

    // ---- Seen / leave ---------------------------------------------------------------------

    pub fn mark_viewed_now(&mut self) -> Option<BotChatEffect> {
        if !self.bot_found {
            return None;
        }
        let at = self.bot_last_reply_at();
        if let Some(at) = at
            && self.seen_reply_at.is_none_or(|seen| at > seen)
        {
            self.seen_reply_at = Some(at);
        }
        self.last_viewed_at = Some(self.now_ms);
        Some(BotChatEffect::MarkViewed {
            bot_id: self.bot_id.clone(),
            reply_at: self.seen_reply_at,
            last_viewed: false,
        })
    }

    pub fn leave_chat(&mut self) -> Option<BotChatEffect> {
        self.on_leave();
        if !self.bot_found {
            return None;
        }
        self.last_viewed_at = Some(self.now_ms);
        Some(BotChatEffect::MarkViewed { bot_id: self.bot_id.clone(), reply_at: self.seen_reply_at, last_viewed: true })
    }

    // ---- Action dispatch ------------------------------------------------------------------

    pub fn handle_action(&mut self, action: BotChatPaneAction) -> Vec<BotChatEffect> {
        let mut effects = Vec::new();
        match action {
            BotChatPaneAction::Send => match self.send(None) {
                Ok((_id, Some(effect))) => effects.push(effect),
                Ok(_) => {}
                Err(err) if err == "Empty message." => self.error = Some(err),
                Err(err) => {
                    self.toasts.push(BotPaneToast { kind: "error".to_owned(), message: err, action_label: None })
                }
            },
            BotChatPaneAction::Queue => match self.send(Some(BusySendMode::Queue)) {
                Ok((_id, Some(effect))) => effects.push(effect),
                Ok(_) => {}
                Err(err) if err == "Empty message." => self.error = Some(err),
                Err(err) => {
                    self.toasts.push(BotPaneToast { kind: "error".to_owned(), message: err, action_label: None })
                }
            },
            BotChatPaneAction::Steer => match self.send(Some(BusySendMode::Steer)) {
                Ok((_id, Some(effect))) => effects.push(effect),
                Ok(_) => {}
                Err(err) if err == "Empty message." => self.error = Some(err),
                Err(err) => {
                    self.toasts.push(BotPaneToast { kind: "error".to_owned(), message: err, action_label: None })
                }
            },
            BotChatPaneAction::Stop => {
                self.stopping_requested = true;
                effects.push(BotChatEffect::Stop { bot_id: self.bot_id.clone() });
            }
            BotChatPaneAction::Retry { failed_id } => match self.retry_failed(&failed_id) {
                Ok(Some(effect)) => effects.push(effect),
                Ok(_) => {}
                Err(err) => self.error = Some(err),
            },
            BotChatPaneAction::RetrySavedResume { request_id } => match self.retry_saved_resume(&request_id) {
                Ok(BotResumeStep::Resume(attempt)) => effects.push(resume_effect(&attempt)),
                Ok(_) => {}
                Err(err) => self.error = Some(err),
            },
            BotChatPaneAction::Resume => match self.resume_clicked() {
                Ok(BotResumeStep::Resume(attempt)) => effects.push(resume_effect(&attempt)),
                Ok(BotResumeStep::ResumeStatus { submission_id, token, request_id }) => {
                    effects.push(BotChatEffect::ResumeStatus {
                        bot_id: self.bot_id.clone(),
                        submission_id,
                        token,
                        request_id,
                    });
                }
                Ok(BotResumeStep::None) => {}
                Err(err) => {
                    self.error = Some(err.clone());
                    self.hidden_interrupted_submission = None;
                    self.resume_sending = false;
                }
            },
            BotChatPaneAction::Dismiss => {
                if let Ok(effect) = self.dismiss_clicked() {
                    effects.push(effect);
                }
            }
            BotChatPaneAction::ConfirmCostConsent => match self.confirm_cost_consent() {
                Ok(BotResumeStep::Resume(attempt)) => effects.push(resume_effect(&attempt)),
                Ok(_) => {}
                Err(err) => {
                    self.error = Some(err.clone());
                    self.toasts.push(BotPaneToast { kind: "error".to_owned(), message: err, action_label: None });
                }
            },
            BotChatPaneAction::CancelCostConsent => self.cancel_cost_consent(),
            BotChatPaneAction::AnswerApproval { wait_id, decision, scope } => {
                if let Some(group) = self.approval_groups().into_iter().find(|g| g.iter().any(|p| p.wait_id == wait_id))
                {
                    let waits: Vec<String> = group.iter().map(|p| p.wait_id.clone()).collect();
                    if waits.iter().any(|id| self.answering_approval_waits.contains(id)) {
                        return effects;
                    }
                    self.begin_approval_answer(&waits, &decision, scope.clone());
                    self.approval_menu_open = None;
                    for (i, prompt) in group.iter().enumerate() {
                        effects.push(BotChatEffect::Approve {
                            bot_id: self.bot_id.clone(),
                            wait_id: prompt.wait_id.clone(),
                            decision: decision.clone(),
                            scope: if i == 0 { scope.clone() } else { None },
                        });
                    }
                }
            }
            BotChatPaneAction::ChooseAlways { wait_id } => {
                return self.handle_action(BotChatPaneAction::AnswerApproval {
                    wait_id,
                    decision: "allow".to_owned(),
                    scope: Some("always".to_owned()),
                });
            }
            BotChatPaneAction::ToggleApprovalMenu { wait_id } => {
                if self.approval_menu_open.as_deref() == Some(wait_id.as_str()) {
                    self.approval_menu_open = None;
                } else {
                    self.approval_menu_open = Some(wait_id);
                }
            }
            BotChatPaneAction::ToggleAccessMenu => {
                self.access_menu_open = !self.access_menu_open;
            }
            BotChatPaneAction::ToggleBusyMenu => {
                self.busy_menu_open = !self.busy_menu_open;
            }
            BotChatPaneAction::ChooseBusyMode { mode } => {
                self.busy_mode = mode;
                self.busy_menu_open = false;
                let action = match mode {
                    BusySendMode::Steer => BotChatPaneAction::Steer,
                    BusySendMode::Queue => BotChatPaneAction::Queue,
                };
                return self.handle_action(action);
            }
            BotChatPaneAction::SwitchToAutoMode => {
                self.approval_mode = "auto".to_owned();
                self.approval_mode_changed = Some("auto".to_owned());
                effects.push(BotChatEffect::SetApprovalMode { mode: "auto".to_owned() });
            }
            BotChatPaneAction::OpenApprovalsSettings => {
                effects.push(BotChatEffect::OpenSettings { section: "approvals".to_owned() });
            }
            BotChatPaneAction::OpenProviders => {
                effects.push(BotChatEffect::OpenSettings { section: "providers".to_owned() });
            }
            BotChatPaneAction::AnswerAccess { wait_id, choice } => {
                self.access_menu_open = false;
                self.access_busy = Some(wait_id.clone());
                effects.push(BotChatEffect::AnswerAccess { bot_id: self.bot_id.clone(), wait_id, choice });
            }
            BotChatPaneAction::AnswerPlan { plan_id, decision } => {
                if self.plan_busy.as_deref() == Some(plan_id.as_str()) {
                    return effects;
                }
                self.plan_busy = Some(plan_id.clone());
                effects.push(BotChatEffect::RespondPlan { bot_id: self.bot_id.clone(), plan_id, decision });
            }
            BotChatPaneAction::SelectQuestionOption { label } => {
                self.question_choice = Some(label);
            }
            BotChatPaneAction::ToggleQuestionCustom => {
                self.question_custom_open = !self.question_custom_open;
            }
            BotChatPaneAction::SubmitQuestion => {
                let Some(question) = self.question().cloned() else { return effects };
                let answer = if self.question_custom_open {
                    let text = self.question_custom.trim();
                    if text.is_empty() {
                        return effects;
                    }
                    Some(("custom", text.to_owned()))
                } else {
                    self.question_choice.as_ref().map(|choice| ("option", choice.clone()))
                };
                let Some((kind, answer)) = answer else { return effects };
                if self.question_answering {
                    return effects;
                }
                self.question_answering = true;
                let response = BotQuestionResponse {
                    version: 1,
                    prompt_id: question.wait_id.clone(),
                    cancelled: false,
                    answers: vec![BotQuestionAnswer { question_index: 0, kind: kind.to_owned(), answer }],
                };
                effects.push(BotChatEffect::AnswerQuestion {
                    bot_id: self.bot_id.clone(),
                    wait_id: question.wait_id,
                    response,
                });
            }
            BotChatPaneAction::NeedsYouNext => {
                let ordered = self.slot_keys();
                if !ordered.is_empty() {
                    let index = self
                        .needs_you_choice
                        .as_ref()
                        .and_then(|chosen| ordered.iter().position(|(key, _)| key == chosen))
                        .unwrap_or(0);
                    let next = (index + 1) % ordered.len();
                    self.needs_you_choice = Some(ordered[next].0.clone());
                    self.resolve_needs_you();
                }
            }
            BotChatPaneAction::NeedsYouPrevious => {
                let ordered = self.slot_keys();
                if !ordered.is_empty() {
                    let index = self
                        .needs_you_choice
                        .as_ref()
                        .and_then(|chosen| ordered.iter().position(|(key, _)| key == chosen))
                        .unwrap_or(0);
                    let prev = (index + ordered.len() - 1) % ordered.len();
                    self.needs_you_choice = Some(ordered[prev].0.clone());
                    self.resolve_needs_you();
                }
            }
            BotChatPaneAction::Reply { text } => {
                let quote = bot_reply_quote(&text);
                self.draft = format!("{quote}{}", self.draft);
                self.message_menu = None;
            }
            BotChatPaneAction::Copy { text } => {
                effects.push(BotChatEffect::CopyText { text });
                self.message_menu = None;
            }
            BotChatPaneAction::ToggleMessageMenu { id } => {
                self.message_menu = id;
            }
            BotChatPaneAction::RemoveQueued { submission_id } => {
                if self.removing.contains(&submission_id) {
                    return effects;
                }
                self.removing.insert(submission_id.clone());
                effects.push(BotChatEffect::WithdrawQueued { bot_id: self.bot_id.clone(), submission_id });
            }
            BotChatPaneAction::DismissConnection { plugin_id } => {
                effects.push(BotChatEffect::DismissConnection { bot_id: self.bot_id.clone(), plugin_id });
            }
            BotChatPaneAction::Connect { plugin_id } => {
                self.connect_busy = Some(plugin_id.clone());
                effects.push(BotChatEffect::Connect { bot_id: self.bot_id.clone(), plugin_id });
            }
            BotChatPaneAction::AddConnection { plugin_id } => {
                self.connect_busy = Some(plugin_id.clone());
                effects.push(BotChatEffect::AddConnection { bot_id: self.bot_id.clone(), plugin_id });
            }
            BotChatPaneAction::RespondProposal { proposal_id, decision, reason } => {
                if self.proposal_busy.is_some() {
                    return effects;
                }
                self.proposal_busy = Some(proposal_id.clone());
                effects.push(BotChatEffect::RespondProposal {
                    bot_id: self.bot_id.clone(),
                    proposal_id,
                    decision,
                    reason,
                });
            }
            BotChatPaneAction::ShowSuggestion { id } => {
                self.chosen_suggestion = Some(id);
            }
            BotChatPaneAction::WhyNot { proposal_id } => {
                self.proposal_why_not.insert(proposal_id, "asking".to_owned());
            }
            BotChatPaneAction::WhyNotReason { proposal_id, reason } => {
                if self.proposal_busy.is_some() {
                    return effects;
                }
                self.proposal_busy = Some(proposal_id.clone());
                effects.push(BotChatEffect::RespondProposal {
                    bot_id: self.bot_id.clone(),
                    proposal_id,
                    decision: "dismiss".to_owned(),
                    reason: Some(reason),
                });
            }
            BotChatPaneAction::TakeHandoff { wait_id } => {
                self.handoff_taken.insert(wait_id.clone());
                let opens = self.handoff().is_some_and(|h| {
                    if h.kind == "sign_in" {
                        h.open_url.is_some()
                    } else if h.target.is_some() {
                        true
                    } else {
                        h.open_url.is_some()
                    }
                });
                if opens {
                    self.handoff_open_in_flight = true;
                    effects.push(BotChatEffect::OpenHandoff { bot_id: self.bot_id.clone(), wait_id });
                }
            }
            BotChatPaneAction::OpenHandoff { wait_id } => {
                if self.handoff_actions_busy() {
                    return effects;
                }
                self.handoff_open_in_flight = true;
                effects.push(BotChatEffect::OpenHandoff { bot_id: self.bot_id.clone(), wait_id });
            }
            BotChatPaneAction::AnswerHandoff { wait_id, outcome } => {
                if self.handoff_actions_busy() {
                    return effects;
                }
                self.handoff_answer_in_flight = true;
                self.pending_handoff_answers.insert(wait_id.clone(), (outcome.clone(), None));
                effects.push(BotChatEffect::AnswerHandoff {
                    bot_id: self.bot_id.clone(),
                    wait_id,
                    outcome,
                    note: None,
                });
            }
            BotChatPaneAction::TogglePanel => {
                self.panel_open = !self.panel_open;
            }
            BotChatPaneAction::OpenMemory => {
                effects.push(BotChatEffect::OpenBotPanel {
                    tab: "memory".to_owned(),
                    bot_id: self.bot_id.clone(),
                    path: None,
                });
            }
            BotChatPaneAction::OpenBotSettings => {
                effects
                    .push(BotChatEffect::OpenBotSettings { bot_id: self.bot_id.clone(), section: "model".to_owned() });
            }
            BotChatPaneAction::UnpauseBot => {
                effects.push(BotChatEffect::UnpauseBot { bot_id: self.bot_id.clone() });
            }
            BotChatPaneAction::AllowMore => {
                if self.allow_more_in_flight {
                    return effects;
                }
                self.allow_more_in_flight = true;
                effects.push(BotChatEffect::AllowMoreSpending { bot_id: self.bot_id.clone() });
            }
            BotChatPaneAction::AnswerIssue { issue_id, action } => {
                effects.push(BotChatEffect::AnswerIssue { bot_id: self.bot_id.clone(), issue_id, action });
            }
            BotChatPaneAction::ScrollToBottom => {
                self.scroll_to_bottom();
            }
            BotChatPaneAction::ApprovalShortcutAllow => {
                effects.extend(self.approval_shortcut(true));
            }
            BotChatPaneAction::ApprovalShortcutDeny => {
                effects.extend(self.approval_shortcut(false));
            }
            BotChatPaneAction::Reload => {
                self.live_failed = None;
                self.live_stale = false;
                self.snapshot_loads += 1;
                effects.push(BotChatEffect::SubscribeLive { bot_id: self.bot_id.clone() });
            }
            BotChatPaneAction::ToggleRecap { id, open } => {
                self.recap_open.insert(id, open);
            }
            BotChatPaneAction::OpenFile { path } => {
                effects.push(BotChatEffect::OpenBotPanel {
                    tab: "files".to_owned(),
                    bot_id: self.bot_id.clone(),
                    path: Some(path),
                });
            }
        }
        effects
    }

    /// Applies an action and keeps the composer's edit buffer in step with programmatic draft edits.
    pub fn dispatch(&mut self, action: BotChatPaneAction, edits: &mut BotChatPaneEdits) -> Vec<BotChatEffect> {
        let draft_before = self.draft.clone();
        let effects = self.handle_action(action);
        if self.draft != draft_before && self.draft != edits.composer.text {
            edits.composer = TextEdit::new(self.draft.clone());
        }
        effects
    }

    /// The keyboard approval shortcut (⌘↩ allow once, ⌘⌫ deny) on the offered card.
    pub fn approval_shortcut(&mut self, allow: bool) -> Vec<BotChatEffect> {
        if self.composer_blocked() || !self.draft.is_empty() || self.attached_photos > 0 {
            return Vec::new();
        }
        let Some(current) = self.current_needs_you_key() else { return Vec::new() };
        if !current.starts_with("approval:") {
            return Vec::new();
        }
        let Some(group) = self.approval_groups().into_iter().next() else { return Vec::new() };
        let Some(first) = group.first() else { return Vec::new() };
        if self.answering_approval_waits.contains(&first.wait_id) {
            return Vec::new();
        }
        self.handle_action(BotChatPaneAction::AnswerApproval {
            wait_id: first.wait_id.clone(),
            decision: if allow { "allow".to_owned() } else { "deny".to_owned() },
            scope: None,
        })
    }

    /// The transcript rows projected with the current activity level (`botTranscriptRows`).
    pub fn transcript_rows(&self) -> Vec<crate::transcript_rows::BotTranscriptRow> {
        let Some(snapshot) = &self.snapshot else { return Vec::new() };
        let held = self.held_arrival_ids();
        let entries: Vec<BotTranscriptEntry> = snapshot
            .entries
            .iter()
            .filter(|e| !self.hidden_failed_turns.contains(e.id()) && !held.contains(e.id()))
            .cloned()
            .collect();
        let queued: Vec<BotQueuedMessage> = snapshot
            .queued
            .iter()
            .filter(|m| !held.contains(&format!("queued:{}", m.submission_id)))
            .cloned()
            .collect();
        let (level, _) = self.chat_activity();
        bot_transcript_rows(
            &entries,
            snapshot.partial.as_deref(),
            &BotTranscriptRowOptions { running: snapshot.state.is_running(), level, queued },
        )
    }
}
