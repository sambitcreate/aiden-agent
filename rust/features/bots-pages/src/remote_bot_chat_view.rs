//! Remote Bot chat view (`renderer/main/remote-bot-chat-view.tsx`).
//!
//! Renders a paired Mac / server Bot's durable conversation: live session following, idempotent
//! sends and optimistic echoes, the one Needs-you slot (hand-off, approval, access, plan,
//! question), routine and memory cards, shared image reads, queued withdrawal, seen tracking and
//! Load older pagination.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use aiden_core::{IdSource, RandomIds};
use rune::Tx;
use serde_json::Value;

mod cards;
mod find;
mod hooks;
mod message_box;
mod rows;
mod sends;
mod view;

use crate::chat_pane::{
    APPROVAL_STATUS_LINE_MS, BotActivityWording, BotAskQuestion, BotChatPaneEdits, BotPaneText, BotPendingQuestion,
    BotQuestionAnswer, BotVoiceInputState, PENDING_SEND_SETTLE_MS, append_dictated, bot_reply_quote, failed_send_draft,
};
use crate::chat_pause::BotSessionState;
use crate::composer_extras::ApprovalKeys;
pub use crate::paired_bot_chat::{remote_bot_chat_view, remote_bot_chat_view_with_hooks};
use crate::remote_bot_session::{
    BotPendingAccessRequest, BotPlanView, RemoteBotActivity, RemoteBotApproval, RemoteBotHandoff,
    RemoteBotLiveSnapshot, RemoteBotSessionEntriesPage, RemoteBotSessionEvent, RemoteBotSessionView,
    RemoteBotSessionWire, host_serves_bot_handoffs, host_shares_bot_sessions,
};
use crate::remote_bot_session_follower::{
    RemoteBotFollowerRequest, RemoteBotOlderOutcome, RemoteBotSessionFollower, RemoteBotStream, RemoteCallError,
};
use crate::transcript_rows::{BotChatActivityLevel, BotTranscriptRow, BotTranscriptRowOptions, bot_transcript_rows};
use crate::turns::BotTranscriptEntry;
pub use hooks::{RemoteBotAvatarRenderer, RemoteBotChatHooks, RemoteBotChatViewHooks, RemoteBotMarkdownRenderer};
pub use view::remote_bot_chat_view_with_composer;

/// Maximum inline image bytes (`MAX_INLINE_IMAGE_BYTES`).
pub const MAX_INLINE_IMAGE_BYTES: usize = 8 * 1024 * 1024;
/// Maximum inline bytes for a composer attachment (`MAX_ATTACHMENT_INLINE_BYTES`: 16 MiB).
pub const MAX_ATTACHMENT_INLINE_BYTES: usize = 16 * 1024 * 1024;
/// Maximum total composer attachments per message (`MAX_ATTACHMENTS_PER_MESSAGE`).
pub const MAX_ATTACHMENTS_PER_MESSAGE: usize = 20;
/// Maximum photos accepted by the paired Bot message protocol (`AIDEN_REMOTE_BOT_MESSAGE_MAX_ATTACHMENTS`).
pub const MAX_REMOTE_BOT_PHOTOS: usize = 10;
/// Maximum highlighted Find-in-chat matches (`CHAT_FIND_MATCH_LIMIT`).
pub const REMOTE_FIND_MATCH_LIMIT: usize = 1_000;

/// One transcript row's slice of the flat Find-in-chat match list `[start, start + count)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteFindRowMatches {
    pub row_key: String,
    pub start: usize,
    pub count: usize,
}

/// Unicode case-folded non-overlapping byte-range matches of `query` in `haystack`
/// (mirrors `aiden_transcript_core::chat_find::find_text_matches`).
pub fn find_remote_text_matches(haystack: &str, query: &str, limit: usize) -> Vec<std::ops::Range<usize>> {
    if limit == 0 || query.trim().is_empty() || haystack.is_empty() {
        return Vec::new();
    }
    let needle: String = query.chars().flat_map(char::to_lowercase).collect();
    if needle.is_empty() {
        return Vec::new();
    }
    let mut folded = String::with_capacity(haystack.len());
    let mut map: Vec<(usize, usize)> = Vec::with_capacity(haystack.len());
    for (orig_start, ch) in haystack.char_indices() {
        let orig_end = orig_start + ch.len_utf8();
        for lower in ch.to_lowercase() {
            let len = lower.len_utf8();
            folded.push(lower);
            for _ in 0..len {
                map.push((orig_start, orig_end));
            }
        }
    }
    let mut out = Vec::new();
    let mut from = 0;
    while out.len() < limit && from < folded.len() {
        let Some(rel) = folded[from..].find(&needle) else { break };
        let f_start = from + rel;
        let f_end = f_start + needle.len();
        let orig_start = map[f_start].0;
        let orig_end = map[f_end - 1].1;
        out.push(orig_start..orig_end);
        from = f_end;
    }
    out
}

/// Formats Find-in-chat match status (`"No matches"`, `"1 of 3"`, `"1 of 1,000+"`).
pub fn format_remote_find_status(total: usize, current: usize) -> String {
    if total == 0 {
        return "No matches".to_owned();
    }
    let capped = total >= REMOTE_FIND_MATCH_LIMIT;
    let shown_index = current.min(total - 1) + 1;
    let total_str = if capped { "1,000+".to_owned() } else { total.to_string() };
    format!("{shown_index} of {total_str}")
}

fn is_rb_find_bar_key(focused: &str) -> bool {
    let leaf = focused.rsplit('/').next().unwrap_or(focused);
    matches!(leaf, "rb-find-bar" | "rb-find-input" | "rb-find-prev" | "rb-find-next" | "rb-find-close")
}

/// Opens Find in chat, or goes back to its box: `dispatch` runs each action on the page's state.
/// Closing it returns the keyboard to what has it now.
pub fn open_find(tx: &mut Tx, mut dispatch: impl FnMut(RemoteBotChatAction)) {
    let return_focus = tx.focused().filter(|k| !is_rb_find_bar_key(k)).map(str::to_owned);
    dispatch(RemoteBotChatAction::RememberFindFocus(return_focus));
    dispatch(RemoteBotChatAction::OpenFind);
    tx.focus_when_shown("rb-find-input", false);
    tx.select_all_text("rb-find-input");
}

fn rb_match_highlight_key(index: usize) -> String {
    format!("rb-find-m-{index}")
}

fn estimate_attachment_bytes(att: &RemoteBotAttachment) -> usize {
    if att.is_image() {
        let raw = att.data.split_once(',').map_or(att.data.as_str(), |(_, b64)| b64).trim();
        let padding = raw.bytes().rev().take_while(|&b| b == b'=').count();
        (raw.len() / 4).saturating_mul(3).saturating_sub(padding)
    } else {
        att.data.len()
    }
}

/// Remaining cumulative inline-byte budget across all staged attachments
/// (`attachmentInlineBytesRemaining`: shared 16 MiB cap).
fn attachment_inline_bytes_remaining(attachments: &[RemoteBotAttachment]) -> usize {
    let used = attachments.iter().fold(0usize, |acc, att| acc.saturating_add(estimate_attachment_bytes(att)));
    MAX_ATTACHMENT_INLINE_BYTES.saturating_sub(used)
}

/// The seen-reply record for paired hosts (`remote-bot-seen.ts`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemoteBotSeen {
    pub host_since: HashMap<String, i64>,
    pub seen_reply_at: HashMap<String, i64>,
}

impl RemoteBotSeen {
    pub fn parse(raw: Option<&str>) -> Self {
        let Some(raw) = raw else { return Self::default() };
        let Ok(value) = serde_json::from_str::<Value>(raw) else { return Self::default() };
        if value.get("version").and_then(Value::as_i64) != Some(2) {
            return Self::default();
        }
        let read = |field: &str| -> HashMap<String, i64> {
            value
                .get(field)
                .and_then(Value::as_object)
                .map(|o| {
                    o.iter()
                        .filter_map(|(k, v)| {
                            let t = v.as_i64()?;
                            (if field == "hostSince" { t >= 0 } else { t > 0 } && !k.is_empty()).then(|| (k.clone(), t))
                        })
                        .collect()
                })
                .unwrap_or_default()
        };
        Self { host_since: read("hostSince"), seen_reply_at: read("seenReplyAt") }
    }

    pub fn serialize(&self) -> String {
        serde_json::json!({ "version": 2, "hostSince": self.host_since, "seenReplyAt": self.seen_reply_at }).to_string()
    }

    pub fn with_seen(&self, key: &str, reply_at: Option<i64>) -> Self {
        let Some(at) = reply_at.filter(|t| *t > 0) else { return self.clone() };
        if at <= self.seen_reply_at.get(key).copied().unwrap_or(0) {
            return self.clone();
        }
        let mut next = self.clone();
        next.seen_reply_at.insert(key.to_owned(), at);
        next
    }

    pub fn unread(&self, host_id: &str, bot_id: &str, last_reply_at: Option<i64>) -> bool {
        let key = format!("{host_id}/{bot_id}");
        let baseline = self.seen_reply_at.get(&key).copied().or_else(|| self.host_since.get(host_id).copied());
        matches!((last_reply_at, baseline), (Some(at), Some(base)) if at > base)
    }
}

/// The newest reply the chat shows, in the host's clock (`remoteBotShownReplyAt`).
pub fn remote_bot_shown_reply_at(entries: &[BotTranscriptEntry], feed_last_reply_at: Option<i64>) -> Option<i64> {
    if entries.is_empty() {
        return None;
    }
    let mut reached = i64::MIN;
    for entry in entries {
        if let Some(at) = entry.at()
            && at > reached
        {
            reached = at;
        }
    }
    if let Some(feed) = feed_last_reply_at
        && feed > 0
        && reached >= feed
    {
        return Some(feed);
    }
    entries.iter().rev().find_map(|entry| match entry {
        BotTranscriptEntry::Assistant { text, at, .. } if !text.trim().is_empty() => *at,
        BotTranscriptEntry::RoutineReport { report, .. } if !report.text.trim().is_empty() => report.at,
        _ => None,
    })
}

/// One optimistic send echo on a remote chat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemotePendingSend {
    /// The send's idempotency key.
    pub request_id: String,
    pub text: String,
    pub seen: HashSet<String>,
    pub at: i64,
    pub queued: bool,
    /// When the host accepted it.
    pub accepted_at: Option<i64>,
}

/// A photo or text file staged in the composer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteBotAttachment {
    pub name: String,
    pub mime_type: String,
    /// `image`, `text` or another kind, which Bots do not take yet.
    pub kind: String,
    /// An image's base64 bytes, or a text file's words.
    pub data: String,
}

impl RemoteBotAttachment {
    fn is_image(&self) -> bool {
        self.kind == "image" && !self.data.is_empty()
    }
}

/// A send on its way, with what goes back in the composer if it fails.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SendOnItsWay {
    key: String,
    draft: String,
    attachments: Vec<RemoteBotAttachment>,
    full_text: String,
    body: Value,
    uploaded: usize,
    attachment_ids: Vec<String>,
}

impl SendOnItsWay {
    fn images(&self) -> Vec<&RemoteBotAttachment> {
        self.attachments.iter().filter(|attachment| attachment.is_image()).collect()
    }
}

/// A send the host may have accepted: replayed exactly, under its key, if sent again.
#[derive(Debug, Clone, PartialEq, Eq)]
struct UnsettledSend {
    full_text: String,
    images: Vec<RemoteBotAttachment>,
    key: String,
    body: Value,
}

/// A hand-off answer the host may have recorded: sent again, it goes under the same key.
#[derive(Debug, Clone, PartialEq, Eq)]
struct HandoffAnswer {
    wait_id: String,
    outcome: String,
    note: Option<String>,
    key: String,
}

/// A routine proposal answer settled locally before the host frame arrives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposalReceipt {
    pub status: String,
    pub routine_id: Option<String>,
}

/// The chat's operations that hold their own buttons, each counted on its own, so one finishing
/// never frees the buttons another is still waiting on (`useBusyOperations`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RemoteBotOperation {
    /// Resume or Dismiss of an interrupted turn.
    Interrupted,
    Answer,
    Handoff,
    Pause,
    Connect,
    Access,
}

/// What the person has chosen or typed for the question on show (`AskUserQuestionComposer`).
#[derive(Debug, Clone, Default)]
pub struct RemoteQuestionDraft {
    prompt: Option<Arc<BotPendingQuestion>>,
    pub index: usize,
    pub answers: Vec<BotQuestionAnswer>,
    pub selected: Vec<String>,
    pub custom_open: bool,
    pub custom: String,
}

impl RemoteQuestionDraft {
    /// The answer Submit would give the question on show.
    pub fn answer(&self) -> Option<BotQuestionAnswer> {
        let question = self.prompt.as_ref()?.questions.get(self.index)?;
        let answer = |kind: &str, answer: String, selected: Vec<String>| BotQuestionAnswer {
            question_index: self.index,
            kind: kind.to_owned(),
            answer,
            selected,
        };
        if self.custom_open {
            let text = self.custom.trim();
            return (!text.is_empty()).then(|| answer("custom", text.to_owned(), Vec::new()));
        }
        let labels = question.options.iter().map(|option| option.label.clone());
        let selected: Vec<String> = labels.filter(|label| self.selected.contains(label)).collect();
        if question.multi_select {
            return (!selected.is_empty()).then(|| answer("multi", String::new(), selected));
        }
        selected.into_iter().next().map(|label| answer("option", label, Vec::new()))
    }

    fn choose(&mut self, label: String) {
        // Picking an answer drops the one being typed (`selectOption`, `toggleMulti`).
        self.custom_open = false;
        self.custom.clear();
        let multi = self
            .prompt
            .as_ref()
            .and_then(|prompt| prompt.questions.get(self.index))
            .is_some_and(|question| question.multi_select);
        if !multi {
            self.selected = vec![label];
        } else if self.selected.contains(&label) {
            self.selected.retain(|chosen| *chosen != label);
        } else {
            self.selected.push(label);
        }
    }

    /// Takes the answer to the question on show; the whole response once every question has one.
    fn submit(&mut self) -> Option<Vec<BotQuestionAnswer>> {
        let answer = self.answer()?;
        self.go_on(Some(answer))
    }

    /// Goes on with an answer, or with none where the person skips the question.
    fn go_on(&mut self, answer: Option<BotQuestionAnswer>) -> Option<Vec<BotQuestionAnswer>> {
        let count = self.prompt.as_ref()?.questions.len();
        let mut answers = self.answers.clone();
        answers.extend(answer);
        if self.index + 1 >= count {
            return Some(answers);
        }
        *self = Self { prompt: self.prompt.clone(), index: self.index + 1, answers, ..Self::default() };
        None
    }
}

/// Actions emitted by the Rune view and handled by [`RemoteBotChatViewState::handle_action`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteBotChatAction {
    Send,
    /// Sends a message that waits for the running reply to end.
    Queue,
    /// Stops the running turn.
    Stop,
    RetryFailed {
        failed_id: String,
        text: String,
    },
    AnswerApproval {
        wait_id: String,
        decision: String,
    },
    AnswerHandoff {
        wait_id: String,
        outcome: String,
    },
    TakeHandoff,
    OpenHandoffAgain,
    FinishHandoffOnHost,
    AnswerAccess {
        wait_id: String,
        choice: String,
    },
    ToggleAccessMenu,
    AnswerPlan {
        plan_id: String,
        decision: String,
    },
    SelectQuestionOption {
        label: String,
    },
    ToggleQuestionCustom,
    SubmitQuestion,
    /// Goes on without an answer to the question on show.
    SkipQuestion,
    /// Closes the questionnaire: the Bot goes on without any answer.
    CloseQuestion,
    LoadOlder,
    Reload,
    OpenBotList,
    Pause,
    Unpause,
    /// Resumes the interrupted turn.
    ResumeTurn,
    /// Dismisses the interrupted turn.
    DismissTurn,
    ReviewAccess,
    RemoveQueued {
        submission_id: String,
    },
    RespondProposal {
        proposal_id: String,
        decision: String,
    },
    Connect {
        plugin_id: String,
    },
    OpenMemory,
    MessageMenuToggle {
        id: Option<String>,
    },
    Copy {
        text: String,
    },
    Reply {
        text: String,
    },
    NeedsYouNext,
    NeedsYouPrevious,
    /// The person scrolled so far from the end that the way back shows, or came back to it.
    ScrolledAway(bool),
    /// The microphone: starts dictation into the message box, or stops it.
    ToggleVoiceInput,
    /// "Show details" and "Hide details" on a plan.
    TogglePlanDetails {
        plan_id: String,
    },
    ToggleMoreMenu,
    /// ⌘↩ (`allow`) or ⌘⌫, pressed while the approval `wait_id` was on show.
    ApprovalShortcut {
        wait_id: String,
        allow: bool,
    },
    OpenFind,
    RememberFindFocus(Option<String>),
    CloseFind,
    FindNext,
    FindPrevious,
    PickAttachments,
    RemoveAttachment {
        index: usize,
    },
}

/// A call the host must make on the remote view's behalf. Every `resource_id` is the Bot's, but for
/// an approval, whose id is the wait it answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteBotChatEffect {
    /// Dictation into the message box starts, or stops and gives its words.
    VoiceInput {
        host_id: String,
        bot_id: String,
        listening: bool,
    },
    /// Answered with [`RemoteBotChatViewState::on_subscribed`].
    Subscribe {
        host_id: String,
        bot_id: String,
    },
    Unsubscribe {
        subscription_id: String,
    },
    /// Answered with [`RemoteBotChatViewState::on_read`].
    ReadSession {
        host_id: String,
        bot_id: String,
        request: u64,
    },
    /// Answered with [`RemoteBotChatViewState::on_older`].
    LoadOlder {
        host_id: String,
        bot_id: String,
        request: u64,
        before: String,
        limit: Option<usize>,
    },
    /// Answered with [`RemoteBotChatViewState::on_photo_uploaded`].
    UploadAttachment {
        host_id: String,
        resource_id: String,
        send_key: String,
        body: Value,
    },
    BotSend {
        host_id: String,
        resource_id: String,
        idempotency_key: String,
        body: Value,
    },
    RespondApproval {
        host_id: String,
        resource_id: String,
        idempotency_key: String,
        body: Value,
    },
    AnswerQuestion {
        host_id: String,
        resource_id: String,
        item_id: String,
        idempotency_key: String,
        body: Value,
    },
    AnswerHandoff {
        host_id: String,
        resource_id: String,
        item_id: String,
        idempotency_key: String,
        body: Value,
    },
    HandoffOpenOnMac {
        host_id: String,
        resource_id: String,
        item_id: String,
        idempotency_key: String,
    },
    OpenExternal {
        url: String,
    },
    AnswerAccess {
        host_id: String,
        resource_id: String,
        item_id: String,
        idempotency_key: String,
        body: Value,
    },
    RespondPlan {
        host_id: String,
        resource_id: String,
        item_id: String,
        idempotency_key: String,
        body: Value,
    },
    WithdrawQueued {
        host_id: String,
        resource_id: String,
        item_id: String,
        idempotency_key: String,
        body: Value,
    },
    RespondProposal {
        host_id: String,
        resource_id: String,
        item_id: String,
        idempotency_key: String,
        body: Value,
    },
    RequestConnection {
        host_id: String,
        resource_id: String,
        idempotency_key: String,
        body: Value,
    },
    BotPause {
        host_id: String,
        resource_id: String,
        idempotency_key: String,
    },
    BotUnpause {
        host_id: String,
        resource_id: String,
        idempotency_key: String,
    },
    BotStop {
        host_id: String,
        resource_id: String,
        idempotency_key: String,
    },
    BotResume {
        host_id: String,
        resource_id: String,
        idempotency_key: String,
    },
    BotDismiss {
        host_id: String,
        resource_id: String,
        idempotency_key: String,
    },
    LoadImage {
        host_id: String,
        resource_id: String,
        item_id: String,
    },
    CopyText {
        text: String,
    },
    MarkSeen {
        key: String,
        reply_at: i64,
    },
    OpenBotList,
    PickAttachments {
        host_id: String,
        bot_id: String,
    },
}

/// The state backing `RemoteBotChatView`.
#[derive(Debug, Clone)]
pub struct RemoteBotChatViewState {
    pub host_id: String,
    pub host_name: String,
    /// What this device calls itself: "Mac" or "computer" (`localComputerNoun`).
    pub computer_noun: String,
    pub bot_id: String,
    pub bot_name: String,
    pub host_features: Vec<String>,
    pub host_capabilities: Vec<String>,
    pub host_unpaired: bool,
    pub feed_last_reply_at: Option<i64>,
    pub row_session_state: Option<String>,
    pub follower: RemoteBotSessionFollower,
    pub draft: String,
    pub attachments: Vec<RemoteBotAttachment>,
    pub pending_sends: Vec<RemotePendingSend>,
    sends: Vec<SendOnItsWay>,
    unsettled_send: Option<UnsettledSend>,
    pub question: RemoteQuestionDraft,
    // What this Mac answered, hidden only while the host's view still holds that same prompt. A
    // Resume asks it again under the same wait id: the host's frame for it is a new prompt.
    settled_question: Option<Arc<BotPendingQuestion>>,
    settled_approval: Option<Arc<RemoteBotApproval>>,
    settled_access: Option<Arc<BotPendingAccessRequest>>,
    settled_plan: Option<Arc<BotPlanView>>,
    settled_handoff: Option<Arc<RemoteBotHandoff>>,
    // The prompts whose answers are on their way.
    answering_question: Option<Arc<BotPendingQuestion>>,
    answering_access: Option<Arc<BotPendingAccessRequest>>,
    answering_plan: Option<Arc<BotPlanView>>,
    /// The card whose answer is on its way: one card gets one answer at a time.
    answering_handoff: Option<HandoffAnswer>,
    unsettled_handoff: Option<HandoffAnswer>,
    pub handoff_taken: HashSet<String>,
    busy: HashMap<RemoteBotOperation, usize>,
    pub access_menu_open: bool,
    pub plan_errors: HashMap<String, String>,
    /// The plan whose details are open.
    pub plan_details_open: Option<String>,
    pub removing_queued: HashSet<String>,
    pub older_on_host_only: bool,
    pub proposal_receipts: HashMap<String, ProposalReceipt>,
    pub proposal_busy: HashSet<String>,
    pub toasts: Vec<(String, String)>,
    pub seen: RemoteBotSeen,
    pub shown_reply_at: Option<i64>,
    pub images_loaded: HashMap<String, String>,
    /// Host-decoded `rune::Image` previews keyed by transcript image row `id`.
    pub shared_images: HashMap<String, rune::Image>,
    pub images_gone: HashSet<String>,
    image_reads: HashSet<String>,
    image_failures: HashMap<String, u8>,
    pub message_menu: Option<String>,
    pub needs_you_choice: Option<String>,
    /// The answered approval's line, and when it was answered.
    pub approval_status: Option<(String, i64)>,
    pub now_ms: i64,
    pub more_menu_open: bool,
    /// The conversation on screen is far from its end.
    pub scrolled_away: bool,
    /// Where dictation into the message box stands.
    pub voice_state: BotVoiceInputState,
    pub find_open: bool,
    pub find_query: String,
    pub find_match_index: usize,
    pub find_return_focus: Option<String>,
    /// Device-local `showToolActivity` preference (`None` falls back to `local_bots_show_tool_activity`).
    pub show_tool_activity_setting: Option<bool>,
    /// Fallback derived from local Bots when `show_tool_activity_setting` is unset (`showsBotToolActivity`).
    pub local_bots_show_tool_activity: bool,
    /// Status-line wording (`resolveBotChatActivity(stored).wording`, defaults to `Follows`,
    /// independent of `show_tool_activity_setting`).
    pub activity_wording_setting: BotActivityWording,
    outbox: Vec<RemoteBotChatEffect>,
}

impl Default for RemoteBotChatViewState {
    fn default() -> Self {
        Self {
            host_id: String::new(),
            host_name: "the other computer".to_owned(),
            computer_noun: "Mac".to_owned(),
            bot_id: String::new(),
            bot_name: "Bot".to_owned(),
            host_features: Vec::new(),
            host_capabilities: Vec::new(),
            host_unpaired: false,
            feed_last_reply_at: None,
            row_session_state: None,
            follower: RemoteBotSessionFollower::default(),
            draft: String::new(),
            attachments: Vec::new(),
            pending_sends: Vec::new(),
            sends: Vec::new(),
            unsettled_send: None,
            question: RemoteQuestionDraft::default(),
            settled_question: None,
            settled_approval: None,
            settled_access: None,
            settled_plan: None,
            settled_handoff: None,
            answering_question: None,
            answering_access: None,
            answering_plan: None,
            answering_handoff: None,
            unsettled_handoff: None,
            handoff_taken: HashSet::new(),
            busy: HashMap::new(),
            access_menu_open: false,
            plan_errors: HashMap::new(),
            plan_details_open: None,
            removing_queued: HashSet::new(),
            older_on_host_only: false,
            proposal_receipts: HashMap::new(),
            proposal_busy: HashSet::new(),
            toasts: Vec::new(),
            seen: RemoteBotSeen::default(),
            shown_reply_at: None,
            images_loaded: HashMap::new(),
            shared_images: HashMap::new(),
            images_gone: HashSet::new(),
            image_reads: HashSet::new(),
            image_failures: HashMap::new(),
            message_menu: None,
            needs_you_choice: None,
            approval_status: None,
            now_ms: 0,
            more_menu_open: false,
            scrolled_away: false,
            voice_state: BotVoiceInputState::Idle,
            find_open: false,
            find_query: String::new(),
            find_match_index: 0,
            find_return_focus: None,
            show_tool_activity_setting: None,
            local_bots_show_tool_activity: false,
            activity_wording_setting: BotActivityWording::Follows,
            outbox: Vec::new(),
        }
    }
}

/// What an answered card said, hidden only while the view still holds that same prompt.
fn unsettled<'a, T>(shown: Option<&'a Arc<T>>, settled: Option<&Arc<T>>) -> Option<&'a Arc<T>> {
    shown.filter(|shown| !settled.is_some_and(|settled| Arc::ptr_eq(shown, settled)))
}

impl RemoteBotChatViewState {
    /// The chat with one Bot of a paired host.
    pub fn new(host_id: &str, host_name: &str, bot_id: &str, bot_name: &str) -> Self {
        Self {
            host_id: host_id.to_owned(),
            host_name: host_name.to_owned(),
            bot_id: bot_id.to_owned(),
            bot_name: bot_name.to_owned(),
            ..Self::default()
        }
    }

    /// Whether this device shows Bot tool activity in this chat (`showsBotToolActivity`).
    pub fn shows_tool_activity(&self) -> bool {
        self.show_tool_activity_setting.unwrap_or(self.local_bots_show_tool_activity)
    }

    /// Effective transcript activity level (`botChatActivityOnDevice`).
    pub fn activity_level(&self) -> BotChatActivityLevel {
        if self.shows_tool_activity() { BotChatActivityLevel::Detailed } else { BotChatActivityLevel::Quiet }
    }

    /// Effective live status line wording (`botChatActivityOnDevice`: kept independent of the
    /// `showToolActivity` toggle, defaulting to `Follows`).
    pub fn activity_wording(&self) -> BotActivityWording {
        self.activity_wording_setting
    }

    /// Whether the paired host supports `bot-attachments-v1` photo uploads.
    pub fn accepts_photos(&self) -> bool {
        self.has_feature("bot-attachments-v1")
    }

    /// Notice shown when a paired host predates `bot-attachments-v1`.
    pub fn update_for_photos_notice(&self) -> String {
        format!("Update Aiden on {} to send photos to {}.", self.host_name, self.bot_name)
    }

    /// Adds picked attachments to the composer, enforcing shared composer caps (20 total, 16 MiB
    /// inline bytes), paired-host photo support (`bot-attachments-v1`), and the paired Bot protocol
    /// limit of 10 photos per message at staging time.
    pub fn add_attachments(&mut self, incoming: Vec<RemoteBotAttachment>) {
        let mut unsupported_kind = false;
        let mut unsupported_photo = false;
        let mut too_large = false;
        let mut too_many_photos = false;
        let mut too_many_total = false;
        for att in incoming {
            if att.kind != "image" && att.kind != "text" {
                unsupported_kind = true;
                continue;
            }
            if att.is_image() && !self.accepts_photos() {
                unsupported_photo = true;
                continue;
            }
            if estimate_attachment_bytes(&att) > attachment_inline_bytes_remaining(&self.attachments) {
                too_large = true;
                continue;
            }
            if self.attachments.len() >= MAX_ATTACHMENTS_PER_MESSAGE {
                too_many_total = true;
                continue;
            }
            let current_photos = self.attachments.iter().filter(|a| a.is_image()).count();
            if att.is_image() && current_photos >= MAX_REMOTE_BOT_PHOTOS {
                too_many_photos = true;
                continue;
            }
            self.attachments.push(att);
        }
        if unsupported_kind {
            self.toast("error", "Bots take photos and text files for now.");
        }
        if unsupported_photo {
            let notice = self.update_for_photos_notice();
            self.toast("error", &notice);
        }
        if too_large {
            self.toast("error", "Attachments must total 16 MB or smaller.");
        }
        if too_many_photos {
            self.toast("error", &format!("You can send up to {MAX_REMOTE_BOT_PHOTOS} photos at a time."));
        }
        if too_many_total {
            self.toast("error", &format!("You can attach up to {MAX_ATTACHMENTS_PER_MESSAGE} files per message."));
        }
    }

    /// Per-row occurrence slices for `find_query` across the current transcript, capped at
    /// [`REMOTE_FIND_MATCH_LIMIT`] (1,000), plus the total match count.
    pub fn find_row_matches(&self) -> (Vec<RemoteFindRowMatches>, usize) {
        if self.find_query.trim().is_empty() {
            return (Vec::new(), 0);
        }
        let mut rows = Vec::new();
        let mut total = 0usize;
        for row in self.transcript_rows() {
            if total >= REMOTE_FIND_MATCH_LIMIT {
                break;
            }
            let remaining = REMOTE_FIND_MATCH_LIMIT - total;
            let (row_key, count) = match row {
                BotTranscriptRow::User { id, text } => {
                    (format!("u-{id}"), find_remote_text_matches(&text, &self.find_query, remaining).len())
                }
                BotTranscriptRow::Assistant { id, text, .. } => {
                    (format!("a-{id}"), find_remote_text_matches(&text, &self.find_query, remaining).len())
                }
                BotTranscriptRow::Routine { id, label, text } => {
                    let c1 = find_remote_text_matches(&label, &self.find_query, remaining).len();
                    let c2 = find_remote_text_matches(&text, &self.find_query, remaining.saturating_sub(c1)).len();
                    (format!("routine-{id}"), c1 + c2)
                }
                _ => continue,
            };
            if count > 0 {
                rows.push(RemoteFindRowMatches { row_key, start: total, count });
                total += count;
            }
        }
        (rows, total)
    }

    /// Row keys in the current transcript containing at least one match (convenience accessor).
    pub fn find_matches(&self) -> Vec<String> {
        self.find_row_matches().0.into_iter().map(|r| r.row_key).collect()
    }

    /// Total match count across all rows (capped at [`REMOTE_FIND_MATCH_LIMIT`]).
    pub fn find_match_total(&self) -> usize {
        self.find_row_matches().1
    }

    fn clamp_find_index(&mut self) {
        if !self.find_open {
            return;
        }
        let total = self.find_match_total();
        if total == 0 {
            self.find_match_index = 0;
        } else if self.find_match_index >= total {
            self.find_match_index = total - 1;
        }
    }

    fn step_find(&mut self, forward: bool) {
        let count = self.find_match_total();
        if count == 0 {
            self.find_match_index = 0;
            return;
        }
        if forward {
            self.find_match_index = (self.find_match_index + 1) % count;
        } else {
            self.find_match_index = if self.find_match_index == 0 { count - 1 } else { self.find_match_index - 1 };
        }
    }

    fn new_key() -> String {
        RandomIds.uuid()
    }

    pub fn shares_sessions(&self) -> bool {
        let f: Vec<&str> = self.host_features.iter().map(String::as_str).collect();
        let c: Vec<&str> = self.host_capabilities.iter().map(String::as_str).collect();
        host_shares_bot_sessions(&f, &c)
    }

    pub fn serves_handoffs(&self) -> bool {
        let c: Vec<&str> = self.host_capabilities.iter().map(String::as_str).collect();
        host_serves_bot_handoffs(&c)
    }

    fn has_feature(&self, feature: &str) -> bool {
        self.host_features.iter().any(|known| known == feature)
    }

    fn has_capability(&self, capability: &str) -> bool {
        self.host_capabilities.iter().any(|granted| granted == capability)
    }

    /// Queued messages only show here when the host sends this Mac its activity frames.
    pub fn offers_queue(&self) -> bool {
        self.has_capability("bot:activity") && self.has_feature("bot-activity-v1")
    }

    /// Whether the page shows the conversation, and not why it cannot.
    pub fn shows_conversation(&self) -> bool {
        !self.host_unpaired
            && self.shares_sessions()
            && !self.follower.gone
            && self.snapshot().is_some_and(|snapshot| snapshot.state != BotSessionState::NeedsModel)
    }

    pub fn session(&self) -> Option<&RemoteBotSessionView> {
        self.follower.view.as_ref()
    }

    pub fn snapshot(&self) -> Option<&RemoteBotLiveSnapshot> {
        self.session().map(|view| &view.snapshot)
    }

    pub fn paused(&self) -> bool {
        self.session().is_some_and(|view| view.paused)
    }

    pub fn running(&self) -> bool {
        self.snapshot().is_some_and(|snapshot| snapshot.state.is_running())
    }

    pub fn is_busy(&self, operation: RemoteBotOperation) -> bool {
        self.busy.get(&operation).is_some_and(|count| *count > 0)
    }

    fn started(&mut self, operation: RemoteBotOperation) {
        *self.busy.entry(operation).or_default() += 1;
    }

    fn finished(&mut self, operation: RemoteBotOperation) {
        if let Some(count) = self.busy.get_mut(&operation) {
            *count = count.saturating_sub(1);
        }
    }

    // ---- What waits on the person ----------------------------------------------------------

    pub fn handoff(&self) -> Option<&Arc<RemoteBotHandoff>> {
        unsettled(self.session()?.handoff.as_ref(), self.settled_handoff.as_ref())
    }

    pub fn approval(&self) -> Option<&Arc<RemoteBotApproval>> {
        unsettled(self.session()?.approval.as_ref(), self.settled_approval.as_ref())
    }

    pub fn pending_question(&self) -> Option<&Arc<BotPendingQuestion>> {
        unsettled(self.snapshot()?.question.as_ref(), self.settled_question.as_ref())
    }

    pub fn access_request(&self) -> Option<&Arc<BotPendingAccessRequest>> {
        unsettled(self.snapshot()?.access_request.as_ref(), self.settled_access.as_ref())
    }

    pub fn plan(&self) -> Option<&Arc<BotPlanView>> {
        unsettled(self.snapshot()?.plan.as_ref(), self.settled_plan.as_ref())
    }

    pub fn pending_plan(&self) -> Option<&Arc<BotPlanView>> {
        self.plan().filter(|plan| plan.status == "pending")
    }

    /// Whether an answer to this plan is on its way.
    pub fn plan_busy(&self, plan_id: &str) -> bool {
        self.answering_plan.as_ref().is_some_and(|plan| plan.plan_id == plan_id)
    }

    /// The question card's current question.
    pub fn question_on_card(&self) -> Option<&BotAskQuestion> {
        self.pending_question()?.questions.get(self.question.index)
    }

    /// One Needs-you slot, as on this Mac's own Bots.
    pub fn slot_keys(&self) -> Vec<String> {
        let mut items = Vec::new();
        if let Some(handoff) = self.handoff() {
            items.push(format!("handoff:{}", handoff.wait_id));
        }
        if let Some(approval) = self.approval() {
            items.push(format!("approval:{}", approval.wait_id));
        }
        if let Some(access) = self.access_request() {
            items.push(format!("access:{}", access.wait_id));
        }
        if let Some(plan) = self.pending_plan() {
            items.push(format!("plan:{}:{}", plan.plan_id, plan.revision));
        }
        if let Some(question) = self.pending_question() {
            items.push(format!("question:{}", question.wait_id));
        }
        items
    }

    fn slot_index(&self, keys: &[String]) -> usize {
        self.needs_you_choice.as_ref().and_then(|chosen| keys.iter().position(|key| key == chosen)).unwrap_or(0)
    }

    pub fn current_slot_key(&self) -> Option<String> {
        let keys = self.slot_keys();
        keys.get(self.slot_index(&keys)).cloned()
    }

    pub fn slot_position(&self) -> Option<(usize, usize)> {
        let keys = self.slot_keys();
        (keys.len() > 1).then(|| (self.slot_index(&keys), keys.len()))
    }

    fn slot_shows(&self, kind: &str) -> bool {
        self.current_slot_key().is_some_and(|key| key.split(':').next() == Some(kind))
    }

    pub fn question_on_show(&self) -> bool {
        self.slot_shows("question")
    }

    // ---- The composer ----------------------------------------------------------------------

    /// Why nothing can be sent now, or `None` when the composer is ready.
    pub fn composer_readiness_message(&self) -> Option<String> {
        let name = &self.bot_name;
        if self.pending_plan().is_some() {
            return Some(if self.slot_shows("plan") {
                "Answer the plan above, then send a message.".to_owned()
            } else {
                "Answer the plan under Needs you, then send a message.".to_owned()
            });
        }
        if self.pending_question().is_some() && !self.question_on_show() {
            let count = self.slot_keys().len();
            return Some(format!("Answer {name}’s question first. It’s {count} of {count} above."));
        }
        if self.paused() {
            return Some(format!("{name} is paused."));
        }
        if let Some(handoff) = self.handoff() {
            // A sign-in happens in the Bot's own browser on its Mac: typing here can't finish it.
            if handoff.kind == "sign_in" {
                return Some(format!("Finish signing in on {}, or skip it.", self.host_name));
            }
            // A password-or-code card is answered on the card alone: whatever is typed here would
            // reach the Bot.
            if !handoff.takes_note {
                return Some(self.no_note_text());
            }
        }
        if self.snapshot().is_some_and(|snapshot| snapshot.state == BotSessionState::Unavailable) {
            // A host that doesn't send pauses here reads one as unavailable; its list row still says why.
            return Some(if self.row_session_state.as_deref() == Some("paused") {
                format!("{name} is paused on {}. Resume it there to send messages.", self.host_name)
            } else {
                format!("{name} can’t take messages on {} right now.", self.host_name)
            });
        }
        None
    }

    fn no_note_text(&self) -> String {
        format!(
            "Enter it yourself, then choose I’m done above. This card takes no note, so a password or code never reaches {}.",
            self.bot_name
        )
    }

    pub fn composer_blocked(&self) -> bool {
        self.snapshot().is_none() || self.composer_readiness_message().is_some()
    }

    pub fn composer_placeholder(&self) -> String {
        if self.composer_blocked() {
            "Can’t send yet".to_owned()
        } else if self.handoff().is_some() {
            "Add a note and send to mark it done".to_owned()
        } else {
            format!("Message {}", self.bot_name)
        }
    }

    /// What the status line says the Bot is doing. A message just sent says "Getting ready" at
    /// once, before the host's state catches up.
    pub fn status_activity(&self) -> Option<RemoteBotActivity> {
        let snapshot = self.snapshot()?;
        let running = snapshot.state.is_running();
        if let Some(activity) = &snapshot.activity {
            let writing = matches!(activity.phase.as_str(), "writing" | "thinking");
            let streaming =
                running && writing && snapshot.partial.as_deref().is_some_and(|text| !text.trim().is_empty());
            if !streaming {
                return Some(activity.clone());
            }
        }
        if running || self.pending_question().is_some() || self.handoff().is_some() || self.pending_plan().is_some() {
            return None;
        }
        let send = self.pending_sends.iter().find(|send| !send.queued)?;
        Some(RemoteBotActivity { phase: "preparing".to_owned(), started_at: send.at, app: None })
    }

    // ---- Following the session -------------------------------------------------------------

    /// Follows the conversation, unless the host does not share it.
    pub fn begin(&mut self) -> Vec<RemoteBotChatEffect> {
        if self.host_unpaired || !self.shares_sessions() {
            return Vec::new();
        }
        let requests = self.follower.start();
        self.absorb(requests)
    }

    /// The chat left the screen.
    pub fn end(&mut self) -> Vec<RemoteBotChatEffect> {
        let requests = self.follower.stop();
        self.absorb(requests)
    }

    pub fn on_subscribed(&mut self, result: Result<(String, RemoteBotStream), String>) -> Vec<RemoteBotChatEffect> {
        let r = self.follower.on_subscribed(result);
        self.absorb(r)
    }

    /// Handles a subscription reply carrying optional initial failure text (`#1160`).
    pub fn on_subscribed_with_failure(
        &mut self,
        result: Result<(String, RemoteBotStream, Option<String>), String>,
    ) -> Vec<RemoteBotChatEffect> {
        let r = self.follower.on_subscribed_with_failure(result);
        self.absorb(r)
    }

    /// Handles a Bot stream open failure (`#1160`).
    pub fn on_stream_failed(&mut self, message: String) -> Vec<RemoteBotChatEffect> {
        self.follower.on_stream_failed(message);
        self.absorb(Vec::new())
    }

    pub fn on_read(
        &mut self,
        req: u64,
        res: Result<RemoteBotSessionWire, RemoteCallError>,
    ) -> Vec<RemoteBotChatEffect> {
        let r = self.follower.on_read(req, res);
        self.absorb(r)
    }

    pub fn on_older(
        &mut self,
        req: u64,
        res: Result<RemoteBotSessionEntriesPage, RemoteCallError>,
    ) -> Vec<RemoteBotChatEffect> {
        let requests = self.follower.on_older(req, res);
        match self.follower.take_older_outcome() {
            Some(RemoteBotOlderOutcome::Unsupported) => self.older_on_host_only = true,
            Some(RemoteBotOlderOutcome::Failed(message)) => {
                self.toast("error", or_else_text(&message, "Aiden couldn’t load older messages."));
            }
            Some(RemoteBotOlderOutcome::Loaded) | None => {}
        }
        self.absorb(requests)
    }

    pub fn on_event(&mut self, event: &RemoteBotSessionEvent) -> Vec<RemoteBotChatEffect> {
        let r = self.follower.on_event(event);
        self.absorb(r)
    }

    /// The stream carried something this Mac cannot read.
    pub fn on_resync(&mut self) -> Vec<RemoteBotChatEffect> {
        let r = self.follower.on_resync();
        self.absorb(r)
    }

    pub fn on_stream(&mut self, stream: RemoteBotStream) -> Vec<RemoteBotChatEffect> {
        self.follower.on_stream(stream);
        self.absorb(Vec::new())
    }

    pub fn reload(&mut self) -> Vec<RemoteBotChatEffect> {
        let r = self.follower.reload();
        self.absorb(r)
    }

    /// While the stream reconnects, reads the session so a change made here shows now.
    fn reload_if_waiting(&mut self) {
        if self.follower.stream != RemoteBotStream::Streaming {
            let requests = self.follower.reload();
            self.push_requests(requests);
        }
    }

    /// Moves the chat's clock on: an accepted send whose entry never showed leaves, and so does an
    /// answered approval's line.
    pub fn tick(&mut self, now_ms: i64) {
        self.now_ms = now_ms;
        self.pending_sends.retain(|send| !send.accepted_at.is_some_and(|at| now_ms - at >= PENDING_SEND_SETTLE_MS));
        if self.approval_status.as_ref().is_some_and(|(_, at)| now_ms - at >= APPROVAL_STATUS_LINE_MS) {
            self.approval_status = None;
        }
    }

    fn push_requests(&mut self, requests: Vec<RemoteBotFollowerRequest>) {
        let (host_id, bot_id) = (self.host_id.clone(), self.bot_id.clone());
        self.outbox.extend(requests.into_iter().map(|request| {
            let (host_id, bot_id) = (host_id.clone(), bot_id.clone());
            match request {
                RemoteBotFollowerRequest::Subscribe => RemoteBotChatEffect::Subscribe { host_id, bot_id },
                RemoteBotFollowerRequest::Unsubscribe { subscription_id } => {
                    RemoteBotChatEffect::Unsubscribe { subscription_id }
                }
                RemoteBotFollowerRequest::Read { request } => {
                    RemoteBotChatEffect::ReadSession { host_id, bot_id, request }
                }
                RemoteBotFollowerRequest::Older { request, before, limit } => {
                    RemoteBotChatEffect::LoadOlder { host_id, bot_id, request, before, limit }
                }
            }
        }));
    }

    /// Takes the follower's new state in, and hands over everything there is to do.
    fn absorb(&mut self, requests: Vec<RemoteBotFollowerRequest>) -> Vec<RemoteBotChatEffect> {
        self.push_requests(requests);
        self.settle_pending_sends();
        self.sync_question();
        self.mark_shown_reply();
        self.read_images();
        self.clamp_find_index();
        std::mem::take(&mut self.outbox)
    }

    /// Answers belong to one prompt: another question never starts with this one's choice or words.
    fn sync_question(&mut self) {
        let shown = self.pending_question().cloned();
        let same = match (&shown, &self.question.prompt) {
            (Some(shown), Some(prompt)) => Arc::ptr_eq(shown, prompt),
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.question = RemoteQuestionDraft { prompt: shown, ..RemoteQuestionDraft::default() };
        }
    }

    fn settle_pending_sends(&mut self) {
        let Some(snapshot) = self.follower.view.as_ref().map(|view| &view.snapshot) else { return };
        let arrivals = arrivals(snapshot);
        let mut taken: HashSet<&str> = HashSet::new();
        self.pending_sends.retain(|send| {
            let arrived = arrivals
                .iter()
                .find(|(id, text)| !taken.contains(id.as_str()) && !send.seen.contains(id) && *text == send.text);
            if let Some((id, _)) = arrived {
                taken.insert(id);
            }
            arrived.is_none()
        });
    }

    /// The newest reply the chat shows is not unread when the person leaves.
    fn mark_shown_reply(&mut self) {
        let entries = self.snapshot().map(|snapshot| snapshot.entries.as_slice()).unwrap_or_default();
        let shown = remote_bot_shown_reply_at(entries, self.feed_last_reply_at);
        if shown == self.shown_reply_at {
            return;
        }
        self.shown_reply_at = shown;
        if let Some(reply_at) = shown {
            let key = format!("{}/{}", self.host_id, self.bot_id);
            self.seen = self.seen.with_seen(&key, Some(reply_at));
            self.outbox.push(RemoteBotChatEffect::MarkSeen { key, reply_at });
        }
    }

    // ---- Shared images ---------------------------------------------------------------------

    fn remote_image_readable(mime: &str, size: usize) -> bool {
        (mime == "image/png" || mime == "image/jpeg") && size > 0 && size <= MAX_INLINE_IMAGE_BYTES
    }

    /// Reads the images the chat shows, a few at a time, while the host's stream is up.
    fn read_images(&mut self) {
        if !self.has_capability("bot:images") || self.follower.stream != RemoteBotStream::Streaming {
            return;
        }
        let Some(view) = &self.follower.view else { return };
        for entry in &view.snapshot.entries {
            if self.image_reads.len() >= REMOTE_IMAGE_READS_PER_HOST {
                return;
            }
            if let BotTranscriptEntry::SharedImage { id, mime_type, size, data, .. } = entry
                && data.is_empty()
                && Self::remote_image_readable(mime_type, *size)
                && !self.images_loaded.contains_key(id)
                && !self.images_gone.contains(id)
                && !self.image_failures.get(id).is_some_and(|failures| *failures > IMAGE_READ_RETRIES)
                && self.image_reads.insert(id.clone())
            {
                self.outbox.push(RemoteBotChatEffect::LoadImage {
                    host_id: self.host_id.clone(),
                    resource_id: self.bot_id.clone(),
                    item_id: id.clone(),
                });
            }
        }
    }

    /// The image's bytes. Bytes that are not the image the transcript listed are never drawn as it.
    pub fn on_image_result(
        &mut self,
        item_id: &str,
        result: Result<(String, Vec<u8>), RemoteCallError>,
    ) -> Vec<RemoteBotChatEffect> {
        self.image_reads.remove(item_id);
        let expected = self.snapshot().and_then(|snapshot| {
            snapshot.entries.iter().find_map(|entry| match entry {
                BotTranscriptEntry::SharedImage { id, mime_type, size, .. } if id == item_id => {
                    Some((mime_type.clone(), *size))
                }
                _ => None,
            })
        });
        match result {
            Ok((mime, bytes)) if expected.as_ref().is_some_and(|(m, size)| *m == mime && *size == bytes.len()) => {
                self.images_loaded.insert(item_id.to_owned(), encode_data_url(&mime, &bytes));
            }
            Err(error) if !image_gone(&error) => {
                *self.image_failures.entry(item_id.to_owned()).or_default() += 1;
            }
            Ok(_) | Err(_) => {
                self.images_gone.insert(item_id.to_owned());
            }
        }
        self.absorb(Vec::new())
    }

    /// Effective entries with shared images filled or replaced by the text fallback (`withRemoteBotImages`).
    pub fn displayed_entries(&self) -> Vec<BotTranscriptEntry> {
        let Some(snapshot) = self.snapshot() else { return Vec::new() };
        let mut entries = snapshot.entries.clone();
        for entry in &mut entries {
            let BotTranscriptEntry::SharedImage { id, name, mime_type, size, data, at } = entry else { continue };
            if !data.is_empty() {
                continue;
            }
            if let Some(url) = self.images_loaded.get(id) {
                data.clone_from(url);
            } else if self.images_gone.contains(id) || !Self::remote_image_readable(mime_type, *size) {
                *entry = BotTranscriptEntry::Assistant {
                    id: id.clone(),
                    text: format!("I shared an image: {name}. Open this chat on its computer to see it."),
                    tool_calls: Vec::new(),
                    stop_reason: Some("stop".to_owned()),
                    at: *at,
                };
            }
        }
        entries
    }

    pub fn transcript_rows(&self) -> Vec<BotTranscriptRow> {
        let Some(snapshot) = self.snapshot() else { return Vec::new() };
        bot_transcript_rows(
            &self.displayed_entries(),
            snapshot.partial.as_deref(),
            &BotTranscriptRowOptions {
                running: snapshot.state.is_running(),
                level: self.activity_level(),
                queued: snapshot.queued.clone(),
            },
        )
    }

    // ---- The hand-off card -----------------------------------------------------------------

    /// What the person types while a hand-off card waits answers it as Done, with their words as
    /// the note.
    fn answer_handoff_with_note(&mut self, handoff: &RemoteBotHandoff) -> Result<(), String> {
        if !self.attachments.is_empty() {
            return Err(if self.attachments.iter().any(|file| file.kind == "image") {
                "Send photos after you answer the card.".to_owned()
            } else {
                "Send files after you answer the card.".to_owned()
            });
        }
        let note = self.draft.trim().to_owned();
        if note.chars().count() > HANDOFF_NOTE_MAX_CHARS {
            return Err("Keep the note under 4,000 characters.".to_owned());
        }
        self.answer_handoff(handoff, "done", (!note.is_empty()).then_some(note))
    }

    fn answer_handoff(
        &mut self,
        handoff: &RemoteBotHandoff,
        outcome: &str,
        note: Option<String>,
    ) -> Result<(), String> {
        if self.answering_handoff.as_ref().is_some_and(|answer| answer.wait_id == handoff.wait_id) {
            return Err("Your answer to this card is still on its way.".to_owned());
        }
        // The same answer after a lost acknowledgement goes again under its key, so the host
        // records it once.
        let lost = self
            .unsettled_handoff
            .take()
            .filter(|lost| lost.wait_id == handoff.wait_id && lost.outcome == outcome && lost.note == note);
        let key = lost.map_or_else(Self::new_key, |lost| lost.key);
        let mut body = serde_json::json!({ "outcome": outcome });
        if let Some(note) = &note {
            body["note"] = Value::String(note.clone());
        }
        self.answering_handoff = Some(HandoffAnswer {
            wait_id: handoff.wait_id.clone(),
            outcome: outcome.to_owned(),
            note,
            key: key.clone(),
        });
        self.started(RemoteBotOperation::Handoff);
        self.outbox.push(RemoteBotChatEffect::AnswerHandoff {
            host_id: self.host_id.clone(),
            resource_id: self.bot_id.clone(),
            item_id: handoff.wait_id.clone(),
            idempotency_key: key,
            body,
        });
        Ok(())
    }

    /// Hides a settled hand-off card, unless the host's view has already moved past it.
    fn hide_handoff(&mut self, wait_id: &str) {
        let shown = self.session().and_then(|view| view.handoff.clone());
        if let Some(shown) = shown.filter(|handoff| handoff.wait_id == wait_id) {
            self.settled_handoff = Some(shown);
        }
    }

    pub fn on_handoff_answer(
        &mut self,
        wait_id: &str,
        result: Result<(), RemoteCallError>,
    ) -> Vec<RemoteBotChatEffect> {
        self.finished(RemoteBotOperation::Handoff);
        let answer = self.answering_handoff.take_if(|answer| answer.wait_id == wait_id);
        match result {
            Ok(()) => {
                self.hide_handoff(wait_id);
                // The words that answered the card; anything typed since stays.
                if answer.is_some_and(|answer| answer.note.as_deref() == Some(self.draft.trim())) {
                    self.draft.clear();
                }
            }
            // Answered on the host or another device, or withdrawn: it stays gone.
            Err(error) if error.remote_code.as_deref() == Some("handoff_expired") => {
                self.hide_handoff(wait_id);
                self.toast("info", ALREADY_ANSWERED);
            }
            Err(error) => {
                if error.outcome_unknown() {
                    self.unsettled_handoff = answer;
                }
                self.toast_failure(&error, "Aiden couldn’t send that answer.");
            }
        }
        self.absorb(Vec::new())
    }

    /// Whether the Bot's own Mac brought the sign-in, or the step on the Bot's screen, forward.
    pub fn on_handoff_open(
        &mut self,
        wait_id: &str,
        result: Result<bool, RemoteCallError>,
    ) -> Vec<RemoteBotChatEffect> {
        self.finished(RemoteBotOperation::Handoff);
        let sign_in = self
            .session()
            .and_then(|view| view.handoff.as_ref())
            .is_some_and(|handoff| handoff.wait_id == wait_id && handoff.kind == "sign_in");
        let what = if sign_in { "signing in" } else { "this step" };
        let host = self.host_name.clone();
        match result {
            Ok(true) => self.toast("success", &format!("Finish {what} on {host}.")),
            Ok(false) => self.toast("info", &format!("Open Aiden on {host} to finish {what}.")),
            Err(error) if error.remote_code.as_deref() == Some("handoff_expired") => {
                self.hide_handoff(wait_id);
                self.toast("info", ALREADY_ANSWERED);
            }
            Err(error) if error.outcome_unknown() => {
                self.toast("error", &format!("{host} may not have received that. Check it before trying again."));
            }
            Err(error) => {
                self.toast("error", or_else_text(&error.message, &format!("Aiden couldn’t reach {host}.")));
            }
        }
        self.absorb(Vec::new())
    }

    /// This Mac's browser did not open the page.
    pub fn on_open_external_failed(&mut self) {
        self.toast("error", "Aiden couldn’t open that page.");
    }

    // ---- Answers from the host -------------------------------------------------------------

    /// The approval was hidden as soon as it was answered; a refused answer brings it back.
    pub fn on_approval_answer(
        &mut self,
        wait_id: &str,
        result: Result<(), RemoteCallError>,
    ) -> Vec<RemoteBotChatEffect> {
        if let Err(error) = result {
            self.approval_status = None;
            self.settled_approval.take_if(|approval| approval.wait_id == wait_id);
            self.toast_failure(&error, "Aiden couldn’t send that answer.");
        }
        self.absorb(Vec::new())
    }

    pub fn on_question_answer(
        &mut self,
        wait_id: &str,
        result: Result<(), RemoteCallError>,
    ) -> Vec<RemoteBotChatEffect> {
        self.finished(RemoteBotOperation::Answer);
        let answered = self.answering_question.take_if(|question| question.wait_id == wait_id);
        match result {
            Ok(()) => {
                self.settled_question = answered;
            }
            Err(error) => self.toast_failure(&error, "Aiden couldn’t send that answer."),
        }
        self.absorb(Vec::new())
    }

    pub fn on_access_answer(&mut self, wait_id: &str, result: Result<(), RemoteCallError>) -> Vec<RemoteBotChatEffect> {
        self.finished(RemoteBotOperation::Access);
        let answered = self.answering_access.take_if(|request| request.wait_id == wait_id);
        let expired = result.as_ref().is_err_and(|e| e.remote_code.as_deref() == Some("access_request_expired"));
        match result {
            Err(error) if !expired => self.toast_failure(&error, "Aiden couldn’t send that answer."),
            _ => {
                // Answered here, or already answered on the host or another device: it stays gone.
                self.settled_access = answered;
                if expired {
                    self.toast("info", ALREADY_ANSWERED);
                }
                self.reload_if_waiting();
            }
        }
        self.absorb(Vec::new())
    }

    /// A refused plan answer keeps the card's buttons and shows why on it.
    pub fn on_plan_answer(
        &mut self,
        plan_id: &str,
        decision: &str,
        result: Result<(), RemoteCallError>,
    ) -> Vec<RemoteBotChatEffect> {
        let answered = self.answering_plan.take_if(|plan| plan.plan_id == plan_id);
        match result {
            Ok(()) => {
                // The plan this answered, never the approved one the host sent since.
                if decision != "stop" {
                    self.settled_plan = answered;
                }
                self.reload_if_waiting();
            }
            Err(error) => {
                let expired = error.remote_code.as_deref() == Some("plan_expired");
                let problem = if expired {
                    or_else_text(&error.message, "That plan was already answered or closed.").to_owned()
                } else {
                    self.problem(&error, "Aiden couldn’t send that answer.")
                };
                self.plan_errors.insert(plan_id.to_owned(), problem);
                if expired {
                    self.reload_if_waiting();
                }
            }
        }
        self.absorb(Vec::new())
    }

    /// The routine is made on the host; `Ok` is the proposal's new status and the routine's id.
    pub fn on_proposal_answer(
        &mut self,
        proposal_id: &str,
        result: Result<(String, Option<String>), RemoteCallError>,
    ) -> Vec<RemoteBotChatEffect> {
        self.proposal_busy.remove(proposal_id);
        match result {
            Ok((status, routine_id)) => {
                self.proposal_receipts.insert(proposal_id.to_owned(), ProposalReceipt { status, routine_id });
            }
            Err(error) => self.toast_failure(&error, "Aiden couldn’t send that answer."),
        }
        self.absorb(Vec::new())
    }

    /// `Ok` is the withdrawal's outcome: `started` when the message had already begun.
    pub fn on_withdraw_result(
        &mut self,
        submission_id: &str,
        result: Result<String, RemoteCallError>,
    ) -> Vec<RemoteBotChatEffect> {
        self.removing_queued.remove(submission_id);
        match result {
            Ok(outcome) => {
                if outcome == "started" {
                    self.toast("info", "That message already started, so it stays.");
                }
                self.reload_if_waiting();
            }
            Err(error) if error.status == Some(404) => {
                let text = format!("Update Aiden on {} to remove a waiting message from here.", self.host_name);
                self.toast("info", &text);
            }
            Err(error) => self.toast_failure(&error, "Aiden couldn’t remove that message."),
        }
        self.absorb(Vec::new())
    }

    /// The host's stream carries the new state once the pause is recorded there.
    pub fn on_pause_result(&mut self, pause: bool, result: Result<(), RemoteCallError>) -> Vec<RemoteBotChatEffect> {
        self.finished(RemoteBotOperation::Pause);
        match result {
            Ok(()) => self.reload_if_waiting(),
            Err(error) => {
                let verb = if pause { "pause" } else { "resume" };
                self.toast_failure(&error, &format!("Aiden couldn’t {verb} {}.", self.bot_name));
            }
        }
        self.absorb(Vec::new())
    }

    /// Resume or Dismiss of an interrupted turn.
    pub fn on_turn_result(&mut self, result: Result<(), RemoteCallError>) {
        self.finished(RemoteBotOperation::Interrupted);
        self.on_stop_result(result);
    }

    pub fn on_stop_result(&mut self, result: Result<(), RemoteCallError>) {
        if let Err(error) = result {
            self.toast_failure(&error, &format!("Aiden couldn’t reach {}.", self.bot_name));
        }
    }

    /// `Ok` is the connection's name, when the host gave one.
    pub fn on_connection_request(&mut self, result: Result<Option<String>, RemoteCallError>) {
        self.finished(RemoteBotOperation::Connect);
        match result {
            Ok(label) => {
                let label = label.unwrap_or_else(|| "it".to_owned());
                self.toast("success", &format!("Finish connecting {label} on {}.", self.host_name));
            }
            Err(error) => self.toast_failure(&error, "Aiden couldn’t ask for that connection."),
        }
    }

    fn toast(&mut self, kind: &str, message: &str) {
        self.toasts.push((kind.to_owned(), message.to_owned()));
    }

    /// What to tell the person about a failed call: the host's own words, or that nobody knows.
    fn problem(&self, error: &RemoteCallError, fallback: &str) -> String {
        if error.outcome_unknown() {
            return format!("{} may not have received that. Check the chat before trying again.", self.host_name);
        }
        or_else_text(&error.message, fallback).to_owned()
    }

    fn toast_failure(&mut self, error: &RemoteCallError, fallback: &str) {
        let problem = self.problem(error, fallback);
        self.toast("error", &problem);
    }

    // ---- Actions ---------------------------------------------------------------------------

    pub fn handle_action(&mut self, action: RemoteBotChatAction) -> Vec<RemoteBotChatEffect> {
        self.act(action);
        self.absorb(Vec::new())
    }

    /// Whether ⌘↩ and ⌘⌫ answer the approval on show; otherwise the message box keeps both keys.
    pub fn approval_shortcut_offered(&self, allow: bool) -> bool {
        self.draft.is_empty()
            && self.attachments.is_empty()
            && self.slot_shows("approval")
            && self.approval().is_some_and(|approval| !allow || approval.can_allow)
    }

    /// What ⌘↩ and ⌘⌫ do to the approval on show.
    fn approval_keys(&self) -> Option<ApprovalKeys> {
        let wait_id = self.approval()?.wait_id.clone();
        let [allow, deny] = [true, false].map(|allow| self.approval_shortcut_offered(allow));
        Some(ApprovalKeys { wait_id, allow, deny })
    }

    /// Answers the approval the person was looking at, never one that came after it.
    fn answer_approval(&mut self, wait_id: &str, decision: &str) {
        let Some(approval) = self.approval().filter(|approval| approval.wait_id == wait_id).cloned() else { return };
        if decision != "deny" && !approval.can_allow {
            return;
        }
        let status = if decision == "deny" { "Denied" } else { "Allowed once" };
        self.approval_status = Some((status.to_owned(), self.now_ms));
        self.outbox.push(RemoteBotChatEffect::RespondApproval {
            host_id: self.host_id.clone(),
            resource_id: approval.wait_id.clone(),
            idempotency_key: Self::new_key(),
            body: serde_json::json!({ "decision": decision }),
        });
        self.settled_approval = Some(approval);
    }

    fn submit_question(&mut self) {
        if self.is_busy(RemoteBotOperation::Answer) {
            return;
        }
        let Some(answers) = self.question.submit() else { return };
        self.respond_to_question(false, &answers);
    }

    fn skip_question(&mut self) {
        if self.is_busy(RemoteBotOperation::Answer) {
            return;
        }
        let Some(answers) = self.question.go_on(None) else { return };
        self.respond_to_question(false, &answers);
    }

    fn close_question(&mut self) {
        if !self.is_busy(RemoteBotOperation::Answer) {
            self.respond_to_question(true, &[]);
        }
    }

    fn respond_to_question(&mut self, cancelled: bool, answers: &[BotQuestionAnswer]) {
        let Some(question) = self.pending_question().cloned() else { return };
        let answers: Vec<Value> = answers.iter().map(BotQuestionAnswer::to_wire).collect();
        let wait_id = question.wait_id.clone();
        self.answering_question = Some(question);
        self.started(RemoteBotOperation::Answer);
        self.outbox.push(RemoteBotChatEffect::AnswerQuestion {
            host_id: self.host_id.clone(),
            resource_id: self.bot_id.clone(),
            item_id: wait_id.clone(),
            idempotency_key: Self::new_key(),
            body: serde_json::json!({ "version": 1, "promptId": wait_id, "cancelled": cancelled, "answers": answers }),
        });
    }

    fn step_slot(&mut self, forward: bool) {
        let keys = self.slot_keys();
        if keys.is_empty() {
            return;
        }
        let step = if forward { 1 } else { keys.len() - 1 };
        let next = (self.slot_index(&keys) + step) % keys.len();
        self.needs_you_choice = keys.into_iter().nth(next);
    }

    fn act(&mut self, action: RemoteBotChatAction) {
        let (host_id, resource_id) = (self.host_id.clone(), self.bot_id.clone());
        match action {
            RemoteBotChatAction::Send => self.send_or_say_why(false),
            RemoteBotChatAction::Queue => self.send_or_say_why(true),
            RemoteBotChatAction::Stop => {
                let idempotency_key = Self::new_key();
                self.outbox.push(RemoteBotChatEffect::BotStop { host_id, resource_id, idempotency_key });
            }
            RemoteBotChatAction::ResumeTurn | RemoteBotChatAction::DismissTurn => {
                if self.is_busy(RemoteBotOperation::Interrupted) {
                    return;
                }
                self.started(RemoteBotOperation::Interrupted);
                let idempotency_key = Self::new_key();
                self.outbox.push(if action == RemoteBotChatAction::ResumeTurn {
                    RemoteBotChatEffect::BotResume { host_id, resource_id, idempotency_key }
                } else {
                    RemoteBotChatEffect::BotDismiss { host_id, resource_id, idempotency_key }
                });
            }
            RemoteBotChatAction::ReviewAccess => {
                let text = format!("Review {}'s access on {}.", self.bot_name, self.host_name);
                self.toast("info", &text);
            }
            // The failed turn's id comes first; the host only needs its words.
            RemoteBotChatAction::RetryFailed { text, .. } => self.send(text, Vec::new(), false),
            RemoteBotChatAction::AnswerApproval { wait_id, decision } => self.answer_approval(&wait_id, &decision),
            RemoteBotChatAction::ApprovalShortcut { wait_id, allow } => {
                if self.approval_shortcut_offered(allow) {
                    self.answer_approval(&wait_id, if allow { "allow" } else { "deny" });
                }
            }
            RemoteBotChatAction::AnswerHandoff { wait_id, outcome } => {
                if let Some(handoff) = self.handoff().filter(|handoff| handoff.wait_id == wait_id).cloned()
                    && let Err(problem) = self.answer_handoff(&handoff, &outcome, None)
                {
                    self.toast("error", &problem);
                }
            }
            RemoteBotChatAction::TakeHandoff | RemoteBotChatAction::OpenHandoffAgain => {
                let Some(handoff) = self.handoff().cloned() else { return };
                self.handoff_taken.insert(handoff.wait_id.clone());
                if let Some(url) = handoff.open_url.clone() {
                    self.outbox.push(RemoteBotChatEffect::OpenExternal { url });
                }
            }
            RemoteBotChatAction::FinishHandoffOnHost => {
                let Some(handoff) = self.handoff().cloned() else { return };
                self.handoff_taken.insert(handoff.wait_id.clone());
                self.started(RemoteBotOperation::Handoff);
                self.outbox.push(RemoteBotChatEffect::HandoffOpenOnMac {
                    host_id,
                    resource_id,
                    item_id: handoff.wait_id.clone(),
                    idempotency_key: Self::new_key(),
                });
            }
            RemoteBotChatAction::ToggleAccessMenu => self.access_menu_open = !self.access_menu_open,
            RemoteBotChatAction::AnswerAccess { wait_id, choice } => {
                self.access_menu_open = false;
                // Another request may have taken its place since the card was drawn.
                let request = self.access_request().filter(|request| request.wait_id == wait_id).cloned();
                let Some(request) = request else { return };
                if self.is_busy(RemoteBotOperation::Access) {
                    return;
                }
                self.answering_access = Some(request);
                self.started(RemoteBotOperation::Access);
                self.outbox.push(RemoteBotChatEffect::AnswerAccess {
                    host_id,
                    resource_id,
                    item_id: wait_id,
                    idempotency_key: Self::new_key(),
                    body: serde_json::json!({ "choice": choice }),
                });
            }
            RemoteBotChatAction::AnswerPlan { plan_id, decision } => {
                let Some(plan) = self.plan().filter(|plan| plan.plan_id == plan_id).cloned() else { return };
                if self.plan_busy(&plan_id) {
                    return;
                }
                self.answering_plan = Some(plan);
                self.plan_errors.remove(&plan_id);
                self.outbox.push(RemoteBotChatEffect::RespondPlan {
                    host_id,
                    resource_id,
                    item_id: plan_id,
                    idempotency_key: Self::new_key(),
                    body: serde_json::json!({ "decision": decision }),
                });
            }
            RemoteBotChatAction::SelectQuestionOption { label } => self.question.choose(label),
            RemoteBotChatAction::ToggleQuestionCustom => self.question.custom_open = !self.question.custom_open,
            RemoteBotChatAction::SubmitQuestion => self.submit_question(),
            RemoteBotChatAction::SkipQuestion => self.skip_question(),
            RemoteBotChatAction::CloseQuestion => self.close_question(),
            RemoteBotChatAction::LoadOlder => {
                let requests = self.follower.load_older();
                self.push_requests(requests);
            }
            RemoteBotChatAction::Reload => {
                let requests = self.follower.reload();
                self.push_requests(requests);
            }
            RemoteBotChatAction::OpenBotList => self.outbox.push(RemoteBotChatEffect::OpenBotList),
            RemoteBotChatAction::Pause | RemoteBotChatAction::Unpause => {
                self.more_menu_open = false;
                if self.is_busy(RemoteBotOperation::Pause) {
                    return;
                }
                self.started(RemoteBotOperation::Pause);
                let idempotency_key = Self::new_key();
                self.outbox.push(if action == RemoteBotChatAction::Pause {
                    RemoteBotChatEffect::BotPause { host_id, resource_id, idempotency_key }
                } else {
                    RemoteBotChatEffect::BotUnpause { host_id, resource_id, idempotency_key }
                });
            }
            RemoteBotChatAction::RemoveQueued { submission_id } => {
                if self.removing_queued.insert(submission_id.clone()) {
                    self.outbox.push(RemoteBotChatEffect::WithdrawQueued {
                        host_id,
                        resource_id,
                        item_id: submission_id,
                        idempotency_key: Self::new_key(),
                        body: serde_json::json!({}),
                    });
                }
            }
            RemoteBotChatAction::RespondProposal { proposal_id, decision } => {
                if self.proposal_busy.insert(proposal_id.clone()) {
                    self.outbox.push(RemoteBotChatEffect::RespondProposal {
                        host_id,
                        resource_id,
                        item_id: proposal_id,
                        idempotency_key: Self::new_key(),
                        body: serde_json::json!({ "decision": decision }),
                    });
                }
            }
            RemoteBotChatAction::Connect { plugin_id } => {
                if !self.has_feature("bot-connection-requests-v1") {
                    let text = format!("Connect it on {}.", self.host_name);
                    self.toast("info", &text);
                    return;
                }
                if self.is_busy(RemoteBotOperation::Connect) {
                    return;
                }
                self.started(RemoteBotOperation::Connect);
                self.outbox.push(RemoteBotChatEffect::RequestConnection {
                    host_id,
                    resource_id,
                    idempotency_key: Self::new_key(),
                    body: serde_json::json!({ "pluginId": plugin_id }),
                });
            }
            RemoteBotChatAction::OpenMemory => {
                let text = format!("Open {}’s memory on {}.", self.bot_name, self.host_name);
                self.toast("info", &text);
            }
            RemoteBotChatAction::MessageMenuToggle { id } => self.message_menu = id,
            RemoteBotChatAction::Copy { text } => {
                self.message_menu = None;
                self.outbox.push(RemoteBotChatEffect::CopyText { text });
            }
            RemoteBotChatAction::Reply { text } => {
                self.message_menu = None;
                if self.question_on_show() {
                    self.toast("error", "Answer the question first, then reply.");
                } else {
                    self.draft = format!("{}{}", bot_reply_quote(&text), self.draft);
                }
            }
            RemoteBotChatAction::ToggleVoiceInput => self.toggle_voice(),
            RemoteBotChatAction::TogglePlanDetails { plan_id } => {
                self.plan_details_open = Some(plan_id).filter(|id| self.plan_details_open.as_ref() != Some(id));
            }
            RemoteBotChatAction::ScrolledAway(away) => self.scrolled_away = away,
            RemoteBotChatAction::ToggleMoreMenu => self.more_menu_open = !self.more_menu_open,
            RemoteBotChatAction::NeedsYouNext => self.step_slot(true),
            RemoteBotChatAction::NeedsYouPrevious => self.step_slot(false),
            RemoteBotChatAction::OpenFind => {
                self.find_open = true;
                self.find_match_index = 0;
            }
            RemoteBotChatAction::RememberFindFocus(target) => {
                self.find_return_focus = target;
            }
            RemoteBotChatAction::CloseFind => {
                self.find_open = false;
                self.find_query.clear();
                self.find_match_index = 0;
                self.find_return_focus = None;
            }
            RemoteBotChatAction::FindNext => self.step_find(true),
            RemoteBotChatAction::FindPrevious => self.step_find(false),
            RemoteBotChatAction::PickAttachments => {
                self.outbox.push(RemoteBotChatEffect::PickAttachments { host_id, bot_id: resource_id });
            }
            RemoteBotChatAction::RemoveAttachment { index } => {
                if index < self.attachments.len() {
                    self.attachments.remove(index);
                }
            }
        }
    }

    fn send_or_say_why(&mut self, queue: bool) {
        if let Err(problem) = self.send_draft(queue) {
            self.toast("error", &problem);
        }
    }

    /// Applies an action and keeps the chat's fields in step with its words.
    pub fn dispatch(&mut self, action: RemoteBotChatAction, edits: &mut BotChatPaneEdits) -> Vec<RemoteBotChatEffect> {
        let effects = self.handle_action(action);
        self.sync_edits(edits);
        effects
    }

    fn toggle_voice(&mut self) {
        let (state, listening) = match self.voice_state {
            BotVoiceInputState::Idle => (BotVoiceInputState::Recording, true),
            BotVoiceInputState::Recording => (BotVoiceInputState::Transcribing, false),
            BotVoiceInputState::Transcribing => return,
        };
        self.voice_state = state;
        let (host_id, bot_id) = (self.host_id.clone(), self.bot_id.clone());
        self.outbox.push(RemoteBotChatEffect::VoiceInput { host_id, bot_id, listening });
    }

    /// The dictated words join what the message box holds.
    pub fn on_voice_transcript(&mut self, transcript: &str) {
        self.voice_state = BotVoiceInputState::Idle;
        append_dictated(&mut self.draft, transcript);
    }

    /// Puts the chat's texts back in its fields; the host also calls it after applying an answer
    /// (a failed send gives its words back, an answered question clears its field).
    pub fn sync_edits(&self, edits: &mut BotChatPaneEdits) {
        if edits.composer.text != self.draft {
            edits.composer.replace_text(self.draft.as_str());
        }
        if edits.question_custom.text != self.question.custom {
            edits.question_custom.replace_text(self.question.custom.as_str());
        }
        if edits.find_query.text != self.find_query {
            edits.find_query.replace_text(self.find_query.as_str());
        }
    }

    /// Words typed in one of the chat's fields.
    pub fn on_text(&mut self, text: BotPaneText) {
        match text {
            BotPaneText::Composer(text) => self.draft = text,
            BotPaneText::QuestionCustom(text) => self.question.custom = text,
            BotPaneText::FindQuery(text) => {
                self.find_query = text;
                self.find_match_index = 0;
            }
        }
    }
}

const ALREADY_ANSWERED: &str = "That card was already answered or closed.";
/// The longest hand-off note (`BOT_HANDOFF_NOTE_MAX_CHARS`).
const HANDOFF_NOTE_MAX_CHARS: usize = 4_000;
/// Reads at a time per host, so a chat full of pictures doesn't crowd out sends and approvals.
const REMOTE_IMAGE_READS_PER_HOST: usize = 3;
/// How often a busy or unreachable host is asked for the same image again.
const IMAGE_READ_RETRIES: u8 = 2;

fn or_else_text<'a>(text: &'a str, fallback: &'a str) -> &'a str {
    if text.is_empty() { fallback } else { text }
}

/// What a send could have become: the person's own messages, waiting or not.
fn arrivals(snapshot: &RemoteBotLiveSnapshot) -> Vec<(String, String)> {
    let shown = snapshot.entries.iter().filter_map(|entry| match entry {
        BotTranscriptEntry::User { id, text, .. } => Some((id.clone(), text.clone())),
        _ => None,
    });
    let queued = snapshot.queued.iter().map(|m| (format!("queued:{}", m.submission_id), m.text.clone()));
    shown.chain(queued).collect()
}

/// The host no longer has the image; reading again won't help (`imageGone`).
fn image_gone(error: &RemoteCallError) -> bool {
    if error.retryable == Some(true) {
        return false;
    }
    let refused = |code: &str| matches!(code, "not_found" | "unsupported" | "capability_denied");
    refused(&error.code)
        || error.remote_code.as_deref().is_some_and(refused)
        || error.status.is_some_and(|status| (400..500).contains(&status) && status != 408 && status != 429)
}

fn encode_data_url(mime: &str, bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    let mut i = 0;
    while i < bytes.len() {
        let b0 = bytes[i] as u32;
        let b1 = bytes.get(i + 1).copied().unwrap_or(0) as u32;
        let b2 = bytes.get(i + 2).copied().unwrap_or(0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if i + 1 < bytes.len() { TABLE[((n >> 6) & 63) as usize] as char } else { '=' });
        out.push(if i + 2 < bytes.len() { TABLE[(n & 63) as usize] as char } else { '=' });
        i += 3;
    }
    format!("data:{mime};base64,{out}")
}
