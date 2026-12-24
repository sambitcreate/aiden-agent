//! Local Bot chat pane (`renderer/main/bots/bot-chat-pane.tsx`).
//!
//! Owns the pane's state machine: live snapshot/events (`useBotLive`), optimistic send echoes and
//! idempotent retries, the Needs-you slot, durable Resume receipts and cost consent, approvals and
//! the Always/Auto offers, questions, connect/routine/lesson cards, the single status slot and the
//! status line wording. The Rune view lives in [`crate::chat_pane_view`].

use std::collections::{HashMap, HashSet};

use aiden_approvals::card_model::ApprovalCardSource;
use aiden_core::{IdSource, RandomIds};
use rune::TextEdit;
use serde::{Deserialize, Serialize};

use crate::activity_steps::bot_phase_word;
use crate::approvals::{
    BotApprovalCardSlotProps, BotApprovalPrompt, BotApprovalSettled, BotApprovalsState, bot_approval_group_key,
    group_bot_approval_prompts,
};
use crate::chat_pause::BotSessionState;
use crate::remote_bot_session::{BotPendingAccessRequest, BotPlanView, RemoteBotHandoff};
use crate::transcript_rows::{BotChatActivityLevel, BotQueuedMessage, BotTranscriptRowOptions, bot_transcript_rows};
use crate::turns::BotTranscriptEntry;

pub use crate::chat_pane_view::{
    BotChatPaneViewHooks, BotSharedImageRef, bot_chat_pane_view, bot_chat_pane_view_with_hooks, bot_panel_handoff,
};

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

/// The draft after a send failed (`failedSendDraft`): its words, then whatever was typed since.
pub(crate) fn failed_send_draft(submitted: &str, current: &str) -> String {
    if current.is_empty() {
        submitted.to_owned()
    } else if submitted.is_empty() || current == submitted {
        current.to_owned()
    } else {
        format!("{submitted}\n\n{current}")
    }
}

/// How long an acknowledged send stays an echo when its entry never shows (`PENDING_SEND_SETTLE_MS`).
pub const PENDING_SEND_SETTLE_MS: i64 = 4_000;
/// How long an answered approval's line stays (`APPROVAL_STATUS_LINE_MS`).
pub const APPROVAL_STATUS_LINE_MS: i64 = 4_000;
/// How long the face's done or error moment lasts (`createBotAvatarSettler`'s `settleMs`).
pub const AVATAR_SETTLE_MS: i64 = 1_500;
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
/// Default time-to-live for info/success toasts before auto-dismissal (4 seconds, matching TS sonner).
pub const TOAST_DEFAULT_TTL_MS: i64 = 4_000;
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

/// The status line's word for a phase (`botActivityDisplay`); an id this version does not know reads
/// as working.
pub fn activity_word(phase: &str, app: Option<&str>, wording: BotActivityWording) -> String {
    use crate::activity_steps::BotToolPhase;
    if wording == BotActivityWording::Thinking && !matches!(phase, "waiting" | "stopping" | "reconnecting") {
        return "Thinking".to_owned();
    }
    let kind = match phase {
        "preparing" => return "Getting ready".to_owned(),
        "thinking" => return "Thinking".to_owned(),
        "writing" => return "Writing".to_owned(),
        "tidying" => return "Tidying up its notes".to_owned(),
        "stopping" => return "Stopping".to_owned(),
        "resuming" => return "Picking up where it left off".to_owned(),
        "reconnecting" => return "Reconnecting to your computer".to_owned(),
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
    bot_phase_word(kind, app)
}

/// How long the turn has run, once that is worth saying (`botElapsedLabel`).
pub fn elapsed_label(started_at: i64, now_ms: i64) -> Option<String> {
    let elapsed = u64::try_from(now_ms - started_at).ok().filter(|elapsed| *elapsed >= 20_000)?;
    Some(crate::activity_steps::bot_duration_label(elapsed))
}

/// After 2 minutes the line says the Bot is still going; once nothing has moved for 10, that this is
/// taking longer than usual. Waiting on the person, or already stopping, it says neither.
pub fn still_going_text(phase: &str, started_at: i64, quiet_since: i64, now_ms: i64) -> Option<&'static str> {
    if matches!(phase, "waiting" | "stopping") || now_ms - started_at < 120_000 {
        return None;
    }
    Some(if now_ms - quiet_since.max(started_at) >= 600_000 {
        "This is taking longer than usual. You can stop it from the message box."
    } else {
        "Still going. I'll message you when it's done."
    })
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
            out.entries.retain(|e| e.id() != entry.id());
            out.entries.push(entry.clone());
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

/// `botIssueActionLabel(action)`: the button's words.
pub fn bot_issue_action_label(action: &serde_json::Value) -> &'static str {
    let text = |key: &str| action.get(key).and_then(|value| value.as_str()).unwrap_or_default();
    match text("kind") {
        "open_settings" => match text("section") {
            "access" => "Review access",
            "connections" => "Open connections",
            "providers" => "Open Providers",
            _ => "Choose a model",
        },
        "resume_routine" => "Resume routine",
        "stop_run" => "Stop run",
        "keep_waiting" => "Keep waiting",
        "open_chat" => "Open chat",
        "allow_folder" => "Allow this folder",
        "dismiss_access" => "Not now",
        _ => "Open",
    }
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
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
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotResumeAcknowledgement {
    #[serde(default)]
    pub acknowledge_unknown_cost: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_submission_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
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

/// Host persistence hook for [`BotResumeJournal`] (`bot-resume-journal.ts`).
///
/// `aiden-desktop` implements this to persist pending Resume attempts in profile storage across
/// restarts. Unit tests use the default in-memory behavior when no store is attached.
pub trait BotResumeJournalStore: std::fmt::Debug {
    /// Loads all saved Resume attempts for `bot_id` (or returns an error if storage is unreadable).
    fn load(&self, bot_id: &str) -> Result<Vec<BotResumeAttempt>, String>;
    /// Persists (inserts or updates) one Resume attempt.
    fn save(&mut self, attempt: &BotResumeAttempt) -> Result<(), String>;
    /// Removes a settled Resume attempt by `bot_id` and `request_id`.
    fn remove(&mut self, bot_id: &str, request_id: &str) -> Result<(), String>;
}

/// Shared handle to a [`BotResumeJournalStore`] so [`BotResumeJournal`] stays `Clone`.
pub type SharedResumeJournalStore = std::rc::Rc<std::cell::RefCell<dyn BotResumeJournalStore>>;

/// The device-local saved Resume journal (`bot-resume-journal.ts`).
#[derive(Debug, Clone, Default)]
pub struct BotResumeJournal {
    pub rows: Vec<BotResumeAttempt>,
    /// Simulates a device whose storage refuses writes (full or off).
    pub storage_failed: bool,
    /// Optional host-supplied persistent store; when `None`, rows live in memory only.
    pub store: Option<SharedResumeJournalStore>,
}

impl BotResumeJournal {
    /// Creates a journal backed by a host persistence store.
    pub fn with_store(store: SharedResumeJournalStore) -> Self {
        Self { rows: Vec::new(), storage_failed: false, store: Some(store) }
    }

    /// Loads saved attempts for `bot_id` from the attached persistence store (if any) into memory.
    pub fn hydrate(&mut self, bot_id: &str) -> Result<Vec<BotResumeAttempt>, String> {
        let Some(store) = &self.store else {
            return Ok(self.pending(bot_id));
        };
        let mut loaded = store.borrow().load(bot_id)?;
        loaded.sort_by_key(|row| row.created_at);
        self.rows.retain(|row| row.bot_id != bot_id);
        self.rows.extend(loaded.iter().cloned());
        Ok(loaded)
    }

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
        // Read the saved rows again first: another pane may have saved one, and a journal that
        // can't be read must not let a second Resume start beside an unknown first one.
        if self.hydrate(&input.bot_id).is_err() {
            return Err("Saved Resume requests need review on this device.");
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
        if let Some(store) = &self.store
            && store.borrow_mut().save(&row).is_err()
        {
            return Err("This device couldn’t retain the Resume request safely.");
        }
        self.rows.retain(|r| r.request_id != row.request_id);
        self.rows.push(row.clone());
        Ok(row)
    }

    /// Removes a confirmed attempt (`settleBotResume`).
    pub fn settle(&mut self, request_id: &str) -> bool {
        let bot_id = self.rows.iter().find(|row| row.request_id == request_id).map(|row| row.bot_id.clone());
        let before = self.rows.len();
        self.rows.retain(|row| row.request_id != request_id);
        let removed = self.rows.len() < before;
        if removed
            && let Some(bot_id) = bot_id
            && let Some(store) = &self.store
            && store.borrow_mut().remove(&bot_id, request_id).is_err()
        {
            self.storage_failed = true;
        }
        removed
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

/// A reply waiting for a provider's usage limit (`UsageLimitWaitView`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotUsageLimitWait {
    pub provider_label: String,
    pub next_try_at: i64,
    pub trying: bool,
    /// `formatUsageLimitTime(nextTryAt, now)`, in the person's timezone.
    pub next_try: String,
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
    /// `option`, `custom` or `multi`.
    pub kind: String,
    pub answer: String,
    /// The chosen labels of a `multi` answer.
    pub selected: Vec<String>,
}

impl BotQuestionAnswer {
    /// The answer as `bots:answerQuestion` and a paired host take it (`AskUserQuestionAnswerV1`).
    pub fn to_wire(&self) -> serde_json::Value {
        if self.kind == "multi" {
            return serde_json::json!({
                "questionIndex": self.question_index, "kind": "multi", "selected": self.selected,
            });
        }
        serde_json::json!({ "questionIndex": self.question_index, "kind": self.kind, "answer": self.answer })
    }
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
    /// Pane clock timestamp (`now_ms`) when this toast was created.
    pub created_at_ms: i64,
    /// Time-to-live in milliseconds before auto-dismissal via [`BotChatPaneState::tick_toasts`].
    pub ttl_ms: i64,
}

impl BotPaneToast {
    /// Returns `true` once `now_ms` has advanced at least `ttl_ms` past `created_at_ms`.
    pub fn is_expired(&self, now_ms: i64) -> bool {
        self.ttl_ms > 0 && now_ms.saturating_sub(self.created_at_ms) >= self.ttl_ms
    }
}

/// One file or image attached to the Bot chat composer draft.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotChatAttachment {
    pub id: String,
    pub name: String,
    pub mime_type: String,
    /// Optional local file path for host upload/send.
    pub path: Option<String>,
    /// Optional inline base64 payload for host upload/send or preview.
    pub data: Option<String>,
}

/// Voice dictation state on the Bot chat composer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BotVoiceInputState {
    #[default]
    Idle,
    Recording,
    Transcribing,
}

/// Edit buffers backing the pane's text fields.
#[derive(Debug, Clone, Default)]
pub struct BotChatPaneEdits {
    pub composer: TextEdit,
    pub question_custom: TextEdit,
    pub find_query: TextEdit,
}

/// Text a pane field now holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotPaneText {
    Composer(String),
    QuestionCustom(String),
    FindQuery(String),
}

/// A card or receipt in the chat that one press answers.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum BotCard {
    /// `add` or `dismiss` (`skillProposals.respond`).
    Skill { proposal_id: String },
    /// `keep` or `dismiss` (`learning.respondLesson`).
    Lesson { lesson_id: String },
    /// `undo` (`learning.undoInChat`, `{ kind: "lesson" }`).
    Learned { lesson_id: String },
    /// `undo` (`learning.undoInChat`, `{ kind: "change" }`).
    MemoryTidy { change_id: String },
    /// `undo`, `apply`, `edited` or `dismiss` (`settingsChanges.respond`).
    Settings { change_id: String },
    /// `cancel` (`routines.delete`).
    WakeUp { wake_up_id: String },
    /// `run_now` (`routines.runNow`).
    SkippedRoutine { routine_id: String },
    /// A "Needs you" issue; its action goes out as [`BotChatEffect::AnswerIssue`].
    Issue { issue_id: String },
}

/// Actions emitted by the Rune view and handled by [`BotChatPaneState::handle_action`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotChatPaneAction {
    Send,
    Queue,
    Steer,
    Stop,
    Retry {
        failed_id: String,
    },
    RetrySavedResume {
        request_id: String,
    },
    Resume,
    Dismiss,
    ConfirmCostConsent,
    CancelCostConsent,
    AnswerApproval {
        wait_id: String,
        decision: String,
        scope: Option<String>,
    },
    ChooseAlways {
        wait_id: String,
    },
    ToggleApprovalMenu {
        wait_id: String,
    },
    ToggleAccessMenu,
    ToggleBusyMenu,
    ChooseBusyMode {
        mode: BusySendMode,
    },
    SwitchToAutoMode,
    OpenApprovalsSettings,
    OpenProviders,
    AnswerAccess {
        wait_id: String,
        choice: String,
    },
    AnswerPlan {
        plan_id: String,
        decision: String,
    },
    SelectQuestionOption {
        label: String,
    },
    ToggleQuestionCustom,
    SubmitQuestion,
    NeedsYouNext,
    NeedsYouPrevious,
    Reply {
        text: String,
    },
    Copy {
        text: String,
    },
    ToggleMessageMenu {
        id: Option<String>,
    },
    RemoveQueued {
        submission_id: String,
    },
    DismissConnection {
        plugin_id: String,
    },
    Connect {
        plugin_id: String,
    },
    AddConnection {
        plugin_id: String,
    },
    RespondProposal {
        proposal_id: String,
        decision: String,
        reason: Option<String>,
    },
    ShowSuggestion {
        id: String,
    },
    WhyNot {
        proposal_id: String,
    },
    WhyNotReason {
        proposal_id: String,
        reason: String,
    },
    AnswerHandoff {
        wait_id: String,
        outcome: String,
    },
    OpenHandoff {
        wait_id: String,
    },
    TakeHandoff {
        wait_id: String,
    },
    TogglePanel,
    OpenMemory,
    OpenBotSettings,
    UnpauseBot,
    AllowMore,
    AnswerIssue {
        issue_id: String,
        action: serde_json::Value,
    },
    AnswerCard {
        card: BotCard,
        decision: String,
    },
    EditHeldInstructions {
        change_id: String,
        instructions: String,
    },
    ViewExchange {
        exchange_id: String,
    },
    OpenLimits,
    RetryUsageLimit,
    ScrollToBottom,
    Reload,
    ToggleRecap {
        id: String,
        open: bool,
    },
    OpenFile {
        path: String,
    },
    ApprovalShortcutAllow,
    ApprovalShortcutDeny,
    /// Composer Attach button: asks the host to open the file/image picker.
    OpenAttachmentPicker,
    /// Removes one staged composer attachment by id.
    RemoveAttachment {
        id: String,
    },
    /// Composer Voice button: toggles voice dictation start/stop.
    ToggleVoiceInput,
    /// Inserts completed voice dictation text into the composer draft.
    InsertVoiceTranscript {
        text: String,
    },
    /// Click on a shared image in the transcript to open full-size preview.
    PreviewImage {
        id: String,
        name: String,
        mime_type: String,
        data: String,
    },
    /// Expands or collapses the "Show details" disclosure on a Bot plan card.
    TogglePlanDetails {
        plan_id: String,
    },
    /// Dismisses a visible toast by index.
    DismissToast {
        index: usize,
    },
}

/// An IPC call the host must make on the pane's behalf.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotChatEffect {
    Send {
        bot_id: String,
        text: String,
        request_id: String,
        when_busy: Option<BusySendMode>,
        photos: usize,
    },
    Stop {
        bot_id: String,
    },
    Resume {
        bot_id: String,
        submission_id: String,
        request_id: String,
        acknowledgement: BotResumeAcknowledgement,
    },
    ResumeStatus {
        bot_id: String,
        submission_id: String,
        token: u64,
        request_id: String,
    },
    Dismiss {
        bot_id: String,
        request_id: String,
    },
    Approve {
        bot_id: String,
        wait_id: String,
        decision: String,
        scope: Option<String>,
    },
    AnswerQuestion {
        bot_id: String,
        wait_id: String,
        response: BotQuestionResponse,
    },
    AnswerHandoff {
        bot_id: String,
        wait_id: String,
        outcome: String,
        note: Option<String>,
    },
    OpenHandoff {
        bot_id: String,
        wait_id: String,
    },
    AnswerAccess {
        bot_id: String,
        wait_id: String,
        choice: String,
    },
    RespondPlan {
        bot_id: String,
        plan_id: String,
        decision: String,
    },
    WithdrawQueued {
        bot_id: String,
        submission_id: String,
    },
    RespondProposal {
        bot_id: String,
        proposal_id: String,
        decision: String,
        reason: Option<String>,
    },
    DismissConnection {
        bot_id: String,
        plugin_id: String,
    },
    Connect {
        bot_id: String,
        plugin_id: String,
    },
    AddConnection {
        bot_id: String,
        plugin_id: String,
    },
    SetApprovalMode {
        mode: String,
    },
    AllowMoreSpending {
        bot_id: String,
    },
    UnpauseBot {
        bot_id: String,
    },
    OpenBotSettings {
        bot_id: String,
        section: String,
    },
    OpenBotPanel {
        tab: String,
        bot_id: String,
        path: Option<String>,
    },
    OpenSettings {
        section: String,
    },
    OpenHandoffPage {
        url: String,
    },
    CopyText {
        text: String,
    },
    AnswerIssue {
        bot_id: String,
        issue_id: String,
        action: serde_json::Value,
    },
    /// One answer to a card; report it with [`BotChatPaneState::on_card_result`].
    AnswerCard {
        bot_id: String,
        card: BotCard,
        decision: String,
    },
    /// Open the instructions editor with the proposed text; saving answers the change `edited`.
    EditHeldInstructions {
        bot_id: String,
        change_id: String,
        instructions: String,
    },
    RetryUsageLimit {
        bot_id: String,
    },
    ViewExchange {
        bot_id: String,
        exchange_id: String,
    },
    MarkViewed {
        bot_id: String,
        reply_at: Option<i64>,
        last_viewed: bool,
    },
    CopyToClipboard {
        text: String,
    },
    SubscribeLive {
        bot_id: String,
    },
    /// Asks the host to open the native file/image picker for the Bot composer.
    PickAttachments {
        bot_id: String,
    },
    /// Asks the host to start voice dictation into the Bot composer.
    StartVoiceInput {
        bot_id: String,
    },
    /// Asks the host to stop voice dictation and deliver the transcript.
    StopVoiceInput {
        bot_id: String,
    },
    /// Asks the host to open a full-size preview for a shared transcript image.
    PreviewImage {
        bot_id: String,
        id: String,
        name: String,
        mime_type: String,
        data: String,
    },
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

/// The Bot approval card's headline (`approvalHeadline`).
pub fn approval_headline(prompt: &BotApprovalPrompt) -> String {
    aiden_approvals::card_model::approval_headline(&ApprovalCardSource {
        tool_name: prompt.tool_name.clone(),
        summary: prompt.summary.clone(),
        preview: None,
    })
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
    match json_str(proposal, "timezone").filter(|timezone| !timezone.is_empty()) {
        Some(timezone) => format!("{label} · {}", aiden_bots::routine_label::bot_routine_timezone_name(&timezone)),
        None => label,
    }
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
    /// Structured composer attachments kept in sync with `attached_photos` / `attachment_names`.
    pub attachments: Vec<BotChatAttachment>,
    /// Current voice dictation state for the composer microphone button.
    pub voice_state: BotVoiceInputState,
    /// Host-decoded `rune::Image` previews keyed by transcript image row `id`.
    pub shared_images: HashMap<String, rune::Image>,
    pub pending_sends: Vec<BotPendingSend>,
    pub unsettled_send: Option<(String, String, String)>,
    /// What each send on its way carried, so a failure gives it all back.
    pub sending_identity: HashMap<String, (String, usize, Vec<String>)>,
    /// Sends that a connector's app made. The composer never held their words, so a failed one
    /// does not put them there.
    pub app_sends: HashSet<String>,
    /// Structured attachments carried by an in-flight send, restored on send failure.
    pub sending_attachments: HashMap<String, Vec<BotChatAttachment>>,
    pub accepted_at: HashMap<String, i64>,
    pub approval_status_at: Option<i64>,
    pub avatar_moment_at: Option<i64>,
    /// Each approval group's answer on its way, by its first wait.
    pub approval_answers: HashMap<String, (String, Option<String>)>,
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
    /// The wait the answers below belong to.
    pub question_wait_id: Option<String>,
    /// The question on show, when the Bot asked several.
    pub question_index: usize,
    pub question_answers: Vec<BotQuestionAnswer>,
    pub question_choice: Option<String>,
    /// Chosen labels while the question takes several.
    pub question_selected: Vec<String>,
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
    pub cards_busy: HashMap<BotCard, String>,
    pub card_receipts: HashMap<BotCard, String>,
    /// The Bot's wake-ups that still wait to fire, from its routines: only those offer Cancel.
    pub waiting_wake_ups: HashSet<String>,
    pub plan_errors: HashMap<String, String>,
    pub plan_busy: Option<String>,
    pub settled_plan: Option<String>,
    /// Plan id whose "Show details" disclosure is currently expanded.
    pub plan_details_open: Option<String>,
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
    pub usage_limit: Option<BotUsageLimitWait>,
    pub spending: Option<BotSpendingStatus>,
    pub spending_refetch_after: Option<i64>,
    pub allow_more_in_flight: bool,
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
            attachments: Vec::new(),
            voice_state: BotVoiceInputState::Idle,
            shared_images: HashMap::new(),
            pending_sends: Vec::new(),
            unsettled_send: None,
            sending_identity: HashMap::new(),
            app_sends: HashSet::new(),
            sending_attachments: HashMap::new(),
            accepted_at: HashMap::new(),
            approval_status_at: None,
            avatar_moment_at: None,
            approval_answers: HashMap::new(),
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
            question_wait_id: None,
            question_index: 0,
            question_answers: Vec::new(),
            question_choice: None,
            question_selected: Vec::new(),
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
            cards_busy: HashMap::new(),
            card_receipts: HashMap::new(),
            waiting_wake_ups: HashSet::new(),
            plan_errors: HashMap::new(),
            plan_busy: None,
            settled_plan: None,
            plan_details_open: None,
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
            usage_limit: None,
            spending: None,
            spending_refetch_after: None,
            allow_more_in_flight: false,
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
    /// A new request id (`crypto.randomUUID()`): the host deduplicates by it, so two panes or two
    /// launches must never mint the same one.
    pub fn mint_uuid(&self) -> String {
        RandomIds.uuid()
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
        self.live_stale = false;
        let buffered = std::mem::take(&mut self.pending_live_events);
        let mut current = snapshot;
        for event in buffered {
            match apply_bot_live_event(&current, &event) {
                Some(next) => current = next,
                // A gap between the snapshot and what arrived meanwhile: read it again.
                None => {
                    self.resubscribe_needed = true;
                    break;
                }
            }
        }
        self.snapshot = Some(current);
        self.resolve_needs_you();
        self.sync_avatar_pose();
        self.settle_pending_sends_now();
        self.sync_interrupted_visibility();
        self.sync_saved_resumes();
        let reply_at = self.bot_last_reply_at();
        if let Some(seq) = self.snapshot.as_ref().map(|s| s.seq).filter(|seq| *seq != self.last_activity_seq) {
            self.last_progress_at = self.now_ms;
            self.last_activity_seq = seq;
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
        self.live_failed = Some(error.into());
        self.live_stale = self.snapshot.is_some();
    }

    pub fn on_live_gone(&mut self) {
        self.live_missing = true;
    }

    pub fn on_live_event(&mut self, event: &BotLiveEvent) -> BotLiveApply {
        if event.bot_id != self.bot_id {
            return BotLiveApply::Ignored;
        }
        if let BotLiveEventKind::Snapshot(next) = &event.kind {
            self.pending_live_events.clear();
            self.on_snapshot((**next).clone());
            return BotLiveApply::Applied;
        }
        // Until the first (or a fresh) snapshot arrives, events wait for it.
        let Some(snapshot) = self.snapshot.clone().filter(|_| !self.resubscribe_needed && !self.live_stale) else {
            self.pending_live_events.push(event.clone());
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
                if let BotLiveEventKind::Plan(next_plan) = &event.kind {
                    self.settled_plan = None;
                    let next_id = next_plan.as_ref().map(|p| p.plan_id.as_str());
                    if self.plan_details_open.as_deref() != next_id {
                        self.plan_details_open = None;
                    }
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
        let phase = self.snapshot.as_ref().and_then(|s| s.activity.as_ref()).map(|a| a.phase.clone());
        let awaiting = !self.approvals.prompts().is_empty()
            || self.snapshot().is_some_and(|s| {
                s.question.is_some()
                    || s.handoff.is_some()
                    || s.access_request.is_some()
                    || s.plan.as_ref().is_some_and(|p| p.status == "pending")
            });
        let pose = if awaiting || phase.as_deref() == Some("waiting") {
            BotAvatarPose::Waiting
        } else if state.is_running() {
            match phase.as_deref() {
                Some("reading") => BotAvatarPose::Reading,
                Some("searching") => BotAvatarPose::Searching,
                Some("editing") => BotAvatarPose::Editing,
                Some("command") | Some("computer") => BotAvatarPose::Command,
                _ => BotAvatarPose::Working,
            }
        } else {
            let end = self.last_turn_end();
            let previous = self.avatar_pose;
            let was_working = !matches!(
                previous,
                BotAvatarPose::Idle | BotAvatarPose::Done | BotAvatarPose::Error | BotAvatarPose::Waiting
            );
            let quiet = end == Some("stopped")
                || self.last_activity_phase.as_deref() == Some("stopping")
                || matches!(state, BotSessionState::Paused { .. });
            if quiet {
                BotAvatarPose::Idle
            } else if was_working {
                // One moment when the turn ends; `tick` settles it to idle.
                self.avatar_moment_at = Some(self.now_ms);
                if end == Some("failed") { BotAvatarPose::Error } else { BotAvatarPose::Done }
            } else if self.avatar_moment_at.is_some() {
                // The failure can arrive just after the turn's end.
                if end == Some("failed") { BotAvatarPose::Error } else { previous }
            } else {
                BotAvatarPose::Idle
            }
        };
        if !matches!(pose, BotAvatarPose::Done | BotAvatarPose::Error) {
            self.avatar_moment_at = None;
        }
        if !state.is_running() {
            self.last_activity_phase = None;
        } else if phase.is_some() {
            self.last_activity_phase = phase;
        }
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

    pub fn status_speech(&self, activity: &BotLiveActivity) -> String {
        let word = activity_word(&activity.phase, activity.app.as_deref(), self.wording);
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
        self.sync_question();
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

    /// The open issue with this id.
    pub fn open_issue(&self, issue_id: &str) -> Option<&serde_json::Value> {
        self.entries().iter().find_map(|entry| match entry {
            BotTranscriptEntry::Issue { id, issue, status, .. }
                if status == "open" && json_str(issue, "id").as_ref().unwrap_or(id) == issue_id =>
            {
                Some(issue)
            }
            _ => None,
        })
    }

    /// The held settings change with this id that still waits.
    pub fn held_change(&self, change_id: &str) -> Option<&serde_json::Value> {
        self.entries().iter().find_map(|entry| match entry {
            BotTranscriptEntry::SettingsChange { id, change, status, .. }
                if status == "pending"
                    && json_str(change, "mode").as_deref() == Some("held")
                    && json_str(change, "changeId").as_ref().unwrap_or(id) == change_id =>
            {
                Some(change)
            }
            _ => None,
        })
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
        let id = format!("attachment-{}", self.mint_uuid());
        self.add_attachment(BotChatAttachment {
            id,
            name: name.to_owned(),
            mime_type: "image/png".to_owned(),
            path: None,
            data: None,
        });
    }

    /// Adds a staged file or image attachment to the composer draft.
    pub fn add_attachment(&mut self, attachment: BotChatAttachment) {
        self.attached_photos += 1;
        self.attachment_names.push(attachment.name.clone());
        self.attachments.push(attachment);
    }

    /// Removes a staged composer attachment by id, returning `true` if found.
    pub fn remove_attachment(&mut self, id: &str) -> bool {
        let Some(pos) = self.attachments.iter().position(|a| a.id == id) else {
            return false;
        };
        let removed = self.attachments.remove(pos);
        self.attached_photos = self.attached_photos.saturating_sub(1);
        if let Some(name_pos) = self.attachment_names.iter().position(|n| n == &removed.name) {
            self.attachment_names.remove(name_pos);
        }
        true
    }

    pub fn clear_attachments(&mut self) {
        self.attached_photos = 0;
        self.attachment_names.clear();
        self.attachments.clear();
    }

    /// Stores a host-decoded [`rune::Image`] preview for a shared transcript image row `id`.
    pub fn set_shared_image(&mut self, id: impl Into<String>, image: rune::Image) {
        self.shared_images.insert(id.into(), image);
    }

    /// Marks voice dictation as actively recording.
    pub fn on_voice_started(&mut self) {
        self.voice_state = BotVoiceInputState::Recording;
    }

    /// Marks voice dictation as transcribing captured audio.
    pub fn on_voice_transcribing(&mut self) {
        self.voice_state = BotVoiceInputState::Transcribing;
    }

    /// Inserts completed voice dictation text into the composer draft and returns to idle.
    pub fn on_voice_transcript(&mut self, transcript: &str) {
        self.voice_state = BotVoiceInputState::Idle;
        let trimmed = transcript.trim();
        if trimmed.is_empty() {
            return;
        }
        if self.draft.is_empty() {
            self.draft = trimmed.to_owned();
        } else if self.draft.ends_with(char::is_whitespace) {
            self.draft.push_str(trimmed);
        } else {
            self.draft.push(' ');
            self.draft.push_str(trimmed);
        }
    }

    /// Stops voice dictation without inserting text.
    pub fn on_voice_stopped(&mut self) {
        self.voice_state = BotVoiceInputState::Idle;
    }

    /// Stops voice dictation and shows an error toast.
    pub fn on_voice_failed(&mut self, message: impl Into<String>) {
        self.voice_state = BotVoiceInputState::Idle;
        self.toast_error(message);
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
        let request_id = self.send_request_id(&text, &identity);
        self.sending_identity
            .insert(request_id.clone(), (identity, self.attached_photos, self.attachment_names.clone()));
        self.sending_attachments.insert(request_id.clone(), self.attachments.clone());
        // A steer joins the running reply, so it reads as sent; only a follow-up waits as Queued.
        self.echo_send(&request_id, &text, self.is_running() && when_busy != Some(BusySendMode::Steer));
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

    /// `appSend`: a message a connector's app asked to send, once the person confirmed it. It goes
    /// as the person's, waits while the Bot is busy, and leaves the composer alone.
    pub fn send_app_message(&mut self, text: &str) -> BotChatEffect {
        let identity = "photos:0:".to_owned();
        let request_id = self.send_request_id(text, &identity);
        self.sending_identity.insert(request_id.clone(), (identity, 0, Vec::new()));
        self.app_sends.insert(request_id.clone());
        self.echo_send(&request_id, text, self.is_running());
        self.content_changed();
        BotChatEffect::Send {
            bot_id: self.bot_id.clone(),
            text: text.to_owned(),
            request_id,
            when_busy: None,
            photos: 0,
        }
    }

    /// The same words and photos sent again after a failure replay under the first request id.
    fn send_request_id(&mut self, text: &str, identity: &str) -> String {
        match self.unsettled_send.take() {
            Some((prev_text, prev_identity, prev_id)) if prev_text == text && prev_identity == identity => prev_id,
            _ => self.mint_uuid(),
        }
    }

    /// Main took the send: its echo settles into its entry, or leaves with [`Self::tick`].
    pub fn on_send_ack(&mut self, request_id: &str) {
        self.app_sends.remove(request_id);
        self.sending_identity.remove(request_id);
        self.sending_attachments.remove(request_id);
        if let Some(send) = self.pending_sends.iter_mut().find(|s| s.request_id == request_id) {
            send.accepted = true;
            self.accepted_at.insert(request_id.to_owned(), self.now_ms);
        }
    }

    pub fn on_send_failed(&mut self, request_id: &str, message: &str) {
        if let Some(send) = self.pending_sends.iter().find(|s| s.request_id == request_id).cloned() {
            self.pending_sends.retain(|s| s.request_id != request_id);
            self.morphing.remove(request_id);
            self.accepted_at.remove(request_id);
            // The words and photos come back, before anything typed or attached since.
            let (identity, photos, mut names) =
                self.sending_identity.remove(request_id).unwrap_or_else(|| ("photos:0:".to_owned(), 0, Vec::new()));
            if self.app_sends.remove(request_id) {
                self.unsettled_send = Some((send.text, identity, request_id.to_owned()));
                self.toast_error(message);
                return;
            }
            let mut restored_attachments = self.sending_attachments.remove(request_id).unwrap_or_default();
            self.draft = failed_send_draft(&send.text, &self.draft);
            self.attached_photos += photos;
            names.append(&mut self.attachment_names);
            self.attachment_names = names;
            restored_attachments.append(&mut self.attachments);
            self.attachments = restored_attachments;
            self.unsettled_send = Some((send.text, identity, request_id.to_owned()));
        }
        self.error = Some(message.to_owned());
        self.toast_error(message);
    }

    /// Moves the pane's clock on: an accepted send whose entry never showed leaves after
    /// [`PENDING_SEND_SETTLE_MS`], an answered approval's line after [`APPROVAL_STATUS_LINE_MS`],
    /// the face's done (or error) moment after [`AVATAR_SETTLE_MS`], and expired toasts after their TTL.
    pub fn tick(&mut self, now_ms: i64) {
        self.now_ms = now_ms;
        let expired: Vec<String> = self
            .accepted_at
            .iter()
            .filter(|(_, at)| now_ms - **at >= PENDING_SEND_SETTLE_MS)
            .map(|(id, _)| id.clone())
            .collect();
        for request_id in expired {
            self.drop_echo(&request_id);
        }
        if self.approval_status_at.is_some_and(|at| now_ms - at >= APPROVAL_STATUS_LINE_MS) {
            self.approval_status = None;
            self.approval_status_at = None;
        }
        if self.avatar_moment_at.is_some_and(|at| now_ms - at >= AVATAR_SETTLE_MS) {
            self.avatar_pose = BotAvatarPose::Idle;
            self.avatar_moment_at = None;
        }
        self.tick_toasts(now_ms);
    }

    /// Removes toasts whose TTL has elapsed at `now_ms`, returning how many were dismissed.
    pub fn tick_toasts(&mut self, now_ms: i64) -> usize {
        self.now_ms = now_ms;
        let before = self.toasts.len();
        self.toasts.retain(|toast| !toast.is_expired(now_ms));
        before - self.toasts.len()
    }

    /// Appends a timestamped toast; every kind lives for [`TOAST_DEFAULT_TTL_MS`], as Sonner's do.
    pub fn push_toast(&mut self, kind: &str, message: impl Into<String>, action_label: Option<String>) {
        self.toasts.push(BotPaneToast {
            kind: kind.to_owned(),
            message: message.into(),
            action_label,
            created_at_ms: self.now_ms,
            ttl_ms: TOAST_DEFAULT_TTL_MS,
        });
    }

    fn show_approval_status(&mut self, status: BotApprovalStatus) {
        self.approval_status = Some(status);
        self.approval_status_at = Some(self.now_ms);
    }

    fn toast_error(&mut self, message: impl Into<String>) {
        self.push_toast("error", message, None);
    }

    pub fn drop_echo(&mut self, request_id: &str) {
        self.accepted_at.remove(request_id);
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
            let files_only =
                !self.attachments.is_empty() && self.attachments.iter().all(|a| !a.mime_type.starts_with("image/"));
            let kind = if files_only { "files" } else { "photos" };
            return Err(format!("Send {kind} after you answer the card."));
        }
        let note = text.trim();
        if note.chars().count() > BOT_HANDOFF_NOTE_MAX_CHARS {
            return Err("Keep the note under 4,000 characters.".to_owned());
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
            self.toast_error(err);
            return;
        }
        if answered {
            if outcome == "done" && note.is_some() {
                self.draft.clear();
            }
        } else {
            self.toast_error("That card was already answered or closed.");
        }
    }

    pub fn on_handoff_open(&mut self, wait_id: &str, opened: &str, error: Option<&str>) {
        self.handoff_open_in_flight = false;
        if let Some(err) = error {
            self.toast_error(err);
            return;
        }
        if opened == "none" {
            let sign_in = self.handoff().is_some_and(|h| h.kind == "sign_in");
            let message =
                if sign_in { "Aiden couldn’t open the sign-in page." } else { "Aiden couldn’t open that page." };
            self.toast_error(message);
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
            let id = self.mint_uuid();
            self.retry_request_ids.insert(failed_id.to_owned(), id.clone());
            id
        };
        self.retrying = true;
        self.hidden_failed_turns.insert(failed_id.to_owned());
        self.echo_send(&request_id, &text, self.is_running());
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
        self.toast_error(message);
    }

    // ---- Queue withdraw -------------------------------------------------------------------

    pub fn on_withdraw_queued(&mut self, submission_id: &str, result: Result<String, String>) {
        self.removing.remove(submission_id);
        match result {
            Ok(outcome) if outcome == "started" => {
                self.push_toast("info", "That message already started, so it stays.", None);
            }
            Ok(_) => {
                if let Some(snapshot) = &mut self.snapshot {
                    snapshot.queued.retain(|q| q.submission_id != submission_id);
                }
            }
            Err(err) => {
                self.toast_error(err);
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
        if self.journal.store.is_some() {
            match self.journal.hydrate(&self.bot_id) {
                Ok(rows) => {
                    self.saved_resumes = rows;
                    self.resume_journal_error = if self.journal.can_save() {
                        None
                    } else {
                        Some("Saved Resume requests need review.".to_owned())
                    };
                }
                Err(err) => {
                    self.saved_resumes.clear();
                    self.resume_journal_error = Some(err);
                }
            }
            return;
        }
        self.saved_resumes = self.journal.pending(&self.bot_id);
        self.resume_journal_error =
            if self.journal.can_save() { None } else { Some("Saved Resume requests need review.".to_owned()) };
    }

    /// Attaches a host persistence store to the resume journal and immediately hydrates any
    /// previously saved Resume attempts for this Bot.
    pub fn attach_resume_journal_store(&mut self, store: SharedResumeJournalStore) {
        self.journal.store = Some(store);
        self.refresh_saved_resumes();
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
        if let Some(pending) = self.journal.hydrate(&self.bot_id)?.into_iter().next() {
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
        if self.resume_sending || !self.visit_active {
            return Ok(BotResumeStep::None);
        }
        let Some(pending) = self.journal.pending(&self.bot_id).into_iter().find(|r| r.request_id == request_id) else {
            return Ok(BotResumeStep::None);
        };
        self.perform_resume_pending(&pending, true)
    }

    /// The preflight's answer. An `Err` was already shown to the person as a toast.
    pub fn on_resume_status(
        &mut self,
        submission_id: &str,
        token: u64,
        request_id: &str,
        status: Result<BotResumeStatus, String>,
    ) -> Result<BotResumeStep, String> {
        self.resume_status_step(submission_id, token, request_id, status).inspect_err(|err| self.toast_error(err))
    }

    fn resume_status_step(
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
        self.resume_sending = false;
        match outcome {
            Ok(BotSessionState::Running { submission_id } | BotSessionState::Interrupted { submission_id, .. })
                if submission_id.is_empty() =>
            {
                self.hidden_interrupted_submission = None;
                self.toast_error("The computer did not confirm the Resume request.");
            }
            Ok(state) => {
                self.journal.settle(request_id);
                self.sync_saved_resumes();
                // The live feed owns the state: the card stays away until it moves on, or comes back
                // when the turn is still (or again) interrupted.
                if state.is_interrupted() || snapshot_state_changed && self.session_state().is_interrupted() {
                    self.hidden_interrupted_submission = None;
                }
            }
            Err(err) => {
                self.hidden_interrupted_submission = None;
                self.toast_error(err);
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
        match outcome {
            Ok(state) => {
                // Confirmed, so a later Dismiss is a new request; a failed one replays its id.
                self.interrupted_request_ids.retain(|_, id| id != request_id);
                if state.is_interrupted() || snapshot_state_changed && self.session_state().is_interrupted() {
                    self.hidden_interrupted_submission = None;
                }
            }
            Err(err) => {
                self.hidden_interrupted_submission = None;
                self.toast_error(err);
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
            self.show_approval_status(BotApprovalStatus::Stale);
        }
        self.sync_avatar_pose();
        self.resolve_needs_you();
    }

    pub fn begin_approval_answer(&mut self, wait_ids: &[String], decision: &str, scope: Option<String>) {
        for id in wait_ids {
            self.answering_approval_waits.insert(id.clone());
            self.approval_errors.remove(id);
        }
        if let Some(first) = wait_ids.first() {
            self.approval_answers.insert(first.clone(), (decision.to_owned(), scope));
        }
    }

    pub fn on_approve_results(&mut self, wait_ids: &[String], results: Vec<Result<bool, String>>) {
        for id in wait_ids {
            self.answering_approval_waits.remove(id);
        }
        let Some((decision, scope)) = wait_ids.first().and_then(|first| self.approval_answers.remove(first)) else {
            return;
        };
        let decided_at = |i: usize| results.get(i).is_some_and(|r| matches!(r, Ok(true)));
        if !(0..wait_ids.len()).any(decided_at) {
            let failed = results.iter().find_map(|r| r.as_ref().err().cloned());
            let message = failed.unwrap_or_else(|| "That approval was already answered or closed.".to_owned());
            if let Some(first) = wait_ids.first() {
                self.approval_errors.insert(first.clone(), message);
            }
            return;
        }
        for (i, wait_id) in wait_ids.iter().enumerate() {
            if decided_at(i) {
                self.approvals.remove(wait_id);
            }
        }
        let always = scope.as_deref() == Some("always") && decided_at(0);
        if decision == "deny" {
            self.show_approval_status(BotApprovalStatus::Deny);
        } else {
            self.show_approval_status(BotApprovalStatus::Allow { scope: always.then(|| "always".to_owned()) });
            if always {
                self.push_toast("success", "Always allow requested.", Some("Manage".to_owned()));
            }
        }
        self.sync_avatar_pose();
        self.resolve_needs_you();
    }

    /// Builds structured [`BotApprovalCardSlotProps`] for a grouped Bot approval card, using
    /// `aiden-approvals` card metadata so a host-supplied `ChatApprovalCard` names the Bot,
    /// keeps its own Always option, and notes how often it was allowed.
    pub fn approval_card_slot_props(&self, group: &[BotApprovalPrompt]) -> BotApprovalCardSlotProps {
        let first = &group[0];
        let wait_ids: Vec<String> = group.iter().map(|p| p.wait_id.clone()).collect();
        let headline = approval_headline(first);
        let card_label = approval_card_label(&self.bot_name, first);
        let tool = aiden_approvals::card_model::tool_label(&first.tool_name);
        let live_status = format!("{} needs approval for {tool}", self.bot_name);
        let always_option = first.always.as_ref().map(|_| {
            (
                bot_always_allow_label(&self.bot_name),
                format!("{} won’t ask again for this. Undo in Settings → Approvals.", self.bot_name),
            )
        });
        let notes = match &first.always {
            Some(always) if always.count >= 3 => {
                vec![format!("You’ve allowed this {} times in the last 2 weeks.", always.count)]
            }
            _ => Vec::new(),
        };
        let repeat_count = first.always.as_ref().map_or(0, |a| a.count);
        let offer_auto =
            should_offer_auto_mode(&self.approval_mode, repeat_count, first.auto_would_judge, self.has_judge_model);
        let busy = wait_ids.iter().any(|id| self.answering_approval_waits.contains(id));
        let error = wait_ids.iter().find_map(|id| self.approval_errors.get(id)).cloned();
        let pending_count = self.needs_you_position().map_or(1, |(_, total)| total);
        BotApprovalCardSlotProps {
            bot_id: self.bot_id.clone(),
            requester: self.bot_name.clone(),
            wait_ids,
            prompt: first.clone(),
            headline,
            card_label,
            live_status,
            always_option,
            notes,
            offer_auto,
            busy,
            error,
            keyboard_shortcuts: self.approval_shortcut_offered(),
            pending_count,
        }
    }

    // ---- Cards: access / plan / question / proposals / connections -------------------------

    pub fn on_access_answer(&mut self, _wait_id: &str, result: Result<bool, String>) {
        self.access_busy = None;
        match result {
            Ok(true) => {}
            Ok(false) => {
                self.toast_error("That card was already answered or closed.");
            }
            Err(err) => {
                self.toast_error(err);
            }
        }
    }

    pub fn on_plan_answer(&mut self, plan_id: &str, decision: &str, result: Result<String, String>) {
        self.plan_busy = None;
        match result {
            Ok(status) if status != "not_waiting" => {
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
            self.toast_error(err);
            return;
        }
        if !answered {
            self.toast_error("That question was already answered or closed.");
        } else {
            self.reset_question();
            self.question_settled = true;
        }
    }

    fn reset_question(&mut self) {
        self.question_settled = false;
        self.question_index = 0;
        self.question_answers.clear();
        self.clear_question_choice();
    }

    fn clear_question_choice(&mut self) {
        self.question_choice = None;
        self.question_selected.clear();
        self.question_custom_open = false;
        self.question_custom.clear();
    }

    /// Answers belong to one wait: another question never starts with this one's choice or words.
    fn sync_question(&mut self) {
        let wait_id = self.question().map(|question| question.wait_id.clone());
        if wait_id != self.question_wait_id {
            if self.question_wait_id.is_some() {
                self.reset_question();
            }
            self.question_wait_id = wait_id;
        }
    }

    /// The question on show.
    pub fn current_question(&self) -> Option<&BotAskQuestion> {
        self.question().and_then(|question| question.questions.get(self.question_index))
    }

    /// The answer Submit would give the question on show.
    pub fn question_answer(&self) -> Option<BotQuestionAnswer> {
        let question = self.current_question()?;
        let answer = |kind: &str, answer: String, selected: Vec<String>| BotQuestionAnswer {
            question_index: self.question_index,
            kind: kind.to_owned(),
            answer,
            selected,
        };
        if self.question_custom_open {
            let text = self.question_custom.trim();
            return (!text.is_empty()).then(|| answer("custom", text.to_owned(), Vec::new()));
        }
        if question.multi_select {
            let labels = question.options.iter().map(|option| option.label.clone());
            let selected: Vec<String> = labels.filter(|label| self.question_selected.contains(label)).collect();
            return (!selected.is_empty()).then(|| answer("multi", String::new(), selected));
        }
        self.question_choice.clone().map(|choice| answer("option", choice, Vec::new()))
    }

    pub fn on_connection_result(&mut self, result: Result<(), String>) {
        self.connect_busy = None;
        if let Err(err) = result {
            self.toast_error(err);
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
            self.toast_error(err);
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

    /// The host's answer to a card: its settled status, or what to tell the person. A refused card
    /// stays answerable.
    pub fn on_card_result(&mut self, card: &BotCard, result: Result<String, String>) {
        self.cards_busy.remove(card);
        match result {
            Ok(status) => {
                self.card_receipts.insert(card.clone(), status);
            }
            Err(err) => self.toast_error(err),
        }
    }

    /// The decision a card is sending, if any.
    pub fn card_busy(&self, card: &BotCard) -> Option<&str> {
        self.cards_busy.get(card).map(String::as_str)
    }

    /// The status a card settled to here, before the live view says so too.
    pub fn card_receipt(&self, card: &BotCard) -> Option<&str> {
        self.card_receipts.get(card).map(String::as_str)
    }

    pub fn on_proposal_why_not(&mut self, proposal_id: &str, result: Result<String, String>) {
        self.proposal_busy = None;
        match result {
            Ok(_) => {
                self.proposal_why_not.insert(proposal_id.to_owned(), "given".to_owned());
            }
            Err(err) => {
                self.proposal_why_not.insert(proposal_id.to_owned(), "asking".to_owned());
                self.toast_error(err);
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
        if state.is_running() && self.usage_limit.is_some() {
            applies.insert(BotStatusKind::UsageLimit);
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
                Err(err) => self.toast_error(err),
            },
            BotChatPaneAction::Queue => match self.send(Some(BusySendMode::Queue)) {
                Ok((_id, Some(effect))) => effects.push(effect),
                Ok(_) => {}
                Err(err) if err == "Empty message." => self.error = Some(err),
                Err(err) => self.toast_error(err),
            },
            BotChatPaneAction::Steer => match self.send(Some(BusySendMode::Steer)) {
                Ok((_id, Some(effect))) => effects.push(effect),
                Ok(_) => {}
                Err(err) if err == "Empty message." => self.error = Some(err),
                Err(err) => self.toast_error(err),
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
                Err(err) => self.toast_error(err),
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
                    self.toast_error(err);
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
                Err(err) => self.toast_error(err),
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
                if self.current_question().is_some_and(|question| question.multi_select) {
                    if self.question_selected.contains(&label) {
                        self.question_selected.retain(|chosen| *chosen != label);
                    } else {
                        self.question_selected.push(label);
                    }
                } else {
                    self.question_choice = Some(label);
                }
            }
            BotChatPaneAction::ToggleQuestionCustom => {
                self.question_custom_open = !self.question_custom_open;
            }
            BotChatPaneAction::SubmitQuestion => {
                let Some(question) = self.question().cloned() else { return effects };
                if self.question_answering {
                    return effects;
                }
                let Some(answer) = self.question_answer() else { return effects };
                let mut answers = self.question_answers.clone();
                answers.push(answer);
                if self.question_index + 1 < question.questions.len() {
                    self.question_answers = answers;
                    self.question_index += 1;
                    self.clear_question_choice();
                    return effects;
                }
                self.question_answering = true;
                let response =
                    BotQuestionResponse { version: 1, prompt_id: question.wait_id.clone(), cancelled: false, answers };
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
                if self.cards_busy.insert(BotCard::Issue { issue_id: issue_id.clone() }, String::new()).is_some() {
                    return effects;
                }
                effects.push(BotChatEffect::AnswerIssue { bot_id: self.bot_id.clone(), issue_id, action });
            }
            BotChatPaneAction::AnswerCard { card, decision } => {
                if self.cards_busy.contains_key(&card) {
                    return effects;
                }
                self.cards_busy.insert(card.clone(), decision.clone());
                effects.push(BotChatEffect::AnswerCard { bot_id: self.bot_id.clone(), card, decision });
            }
            BotChatPaneAction::EditHeldInstructions { change_id, instructions } => {
                let bot_id = self.bot_id.clone();
                effects.push(BotChatEffect::EditHeldInstructions { bot_id, change_id, instructions });
            }
            BotChatPaneAction::ViewExchange { exchange_id } => {
                effects.push(BotChatEffect::ViewExchange { bot_id: self.bot_id.clone(), exchange_id });
            }
            BotChatPaneAction::RetryUsageLimit => {
                effects.push(BotChatEffect::RetryUsageLimit { bot_id: self.bot_id.clone() });
            }
            BotChatPaneAction::OpenLimits => {
                effects.push(BotChatEffect::OpenSettings { section: "limits".to_owned() });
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
                // The view on screen stays, marked stale, until the fresh snapshot lands.
                self.live_stale = self.snapshot.is_some();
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
            BotChatPaneAction::OpenAttachmentPicker => {
                if !self.composer_blocked() {
                    effects.push(BotChatEffect::PickAttachments { bot_id: self.bot_id.clone() });
                }
            }
            BotChatPaneAction::RemoveAttachment { id } => {
                self.remove_attachment(&id);
            }
            BotChatPaneAction::ToggleVoiceInput => {
                if self.composer_blocked() {
                    return effects;
                }
                match self.voice_state {
                    BotVoiceInputState::Idle => {
                        self.voice_state = BotVoiceInputState::Recording;
                        effects.push(BotChatEffect::StartVoiceInput { bot_id: self.bot_id.clone() });
                    }
                    BotVoiceInputState::Recording => {
                        self.voice_state = BotVoiceInputState::Transcribing;
                        effects.push(BotChatEffect::StopVoiceInput { bot_id: self.bot_id.clone() });
                    }
                    BotVoiceInputState::Transcribing => {}
                }
            }
            BotChatPaneAction::InsertVoiceTranscript { text } => {
                self.on_voice_transcript(&text);
            }
            BotChatPaneAction::PreviewImage { id, name, mime_type, data } => {
                effects.push(BotChatEffect::PreviewImage { bot_id: self.bot_id.clone(), id, name, mime_type, data });
            }
            BotChatPaneAction::TogglePlanDetails { plan_id } => {
                if self.plan_details_open.as_deref() == Some(plan_id.as_str()) {
                    self.plan_details_open = None;
                } else {
                    self.plan_details_open = Some(plan_id);
                }
            }
            BotChatPaneAction::DismissToast { index } => {
                if index < self.toasts.len() {
                    self.toasts.remove(index);
                }
            }
        }
        effects
    }

    /// Applies an action and keeps the composer's edit buffer in step with programmatic draft edits.
    pub fn dispatch(&mut self, action: BotChatPaneAction, edits: &mut BotChatPaneEdits) -> Vec<BotChatEffect> {
        let effects = self.handle_action(action);
        self.sync_edits(edits);
        effects
    }

    /// Puts the pane's texts back in its fields; the host also calls it after applying an answer
    /// (a failed send gives its words back, an answered question clears its field).
    pub fn sync_edits(&self, edits: &mut BotChatPaneEdits) {
        if edits.composer.text != self.draft {
            edits.composer = TextEdit::new(self.draft.clone());
        }
        if edits.question_custom.text != self.question_custom {
            edits.question_custom = TextEdit::new(self.question_custom.clone());
        }
    }

    /// Whether ⌘↩ and ⌘⌫ answer a card now; otherwise the message box keeps both keys.
    pub fn approval_shortcut_offered(&self) -> bool {
        self.draft.is_empty() && self.current_needs_you_key().is_some_and(|key| key.starts_with("approval:"))
    }

    /// The keyboard approval shortcut (⌘↩ allow once, ⌘⌫ deny) on the offered card.
    pub fn approval_shortcut(&mut self, allow: bool) -> Vec<BotChatEffect> {
        if !self.approval_shortcut_offered() {
            return Vec::new();
        }
        let Some(current) = self.current_needs_you_key() else { return Vec::new() };
        if !current.starts_with("approval:") {
            return Vec::new();
        }
        // The card on show, never another one waiting behind it.
        let on_show = |group: &Vec<BotApprovalPrompt>| {
            group.first().is_some_and(|first| format!("approval:{}", bot_approval_group_key(first)) == current)
        };
        let Some(first) = self.approval_groups().into_iter().find(on_show).and_then(|group| group.into_iter().next())
        else {
            return Vec::new();
        };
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
