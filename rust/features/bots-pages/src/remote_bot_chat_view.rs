//! Remote Bot chat view (`renderer/main/remote-bot-chat-view.tsx`).
//!
//! Renders a paired Mac / server Bot's durable conversation: live session following, idempotent
//! sends and optimistic echoes, the one Needs-you slot (hand-off, approval, access, plan,
//! question), routine and memory cards, shared image reads, queued withdrawal, seen tracking and
//! Load older pagination.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use aiden_core::{IdSource, RandomIds};
use aiden_ui::ShapeExt as _;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use rune::{Align, El, Key, KeyEvent, ScrollSpec, Side, TextHighlight, Tx, col, edit_access, el, row, text_input};
use serde_json::Value;

use crate::approvals::BotApprovalPrompt;
use crate::chat_pane::{
    APPROVAL_STATUS_LINE_MS, BOT_ACCESS_CHANGED_TEXT, BOT_INTERRUPTED_TEXT, BotActivityWording, BotAskQuestion,
    BotChatPaneEdits, BotPaneText, BotPendingQuestion, BotQuestionAnswer, PENDING_SEND_SETTLE_MS, activity_word,
    approval_card_label, approval_headline, bot_reply_quote, elapsed_label, failed_send_draft, json_str,
    still_going_text, url_host,
};
use crate::chat_pane_view::{open_access_title, plan_progress};
use crate::chat_pause::BotSessionState;
use crate::composer_busy::{box_is_empty, queue_button};
use crate::composer_extras::{ApprovalKeys, BotComposerExtras, approval_key};
pub use crate::paired_bot_chat::{remote_bot_chat_view, remote_bot_chat_view_with_hooks};
use crate::remote_bot_session::{
    BotPendingAccessRequest, BotPlanView, RemoteBotActivity, RemoteBotApproval, RemoteBotHandoff,
    RemoteBotLiveSnapshot, RemoteBotSessionEntriesPage, RemoteBotSessionEvent, RemoteBotSessionView,
    RemoteBotSessionWire, host_serves_bot_handoffs, host_shares_bot_sessions, remote_bot_session_gap_description,
};
use crate::remote_bot_session_follower::{
    RemoteBotFollowerRequest, RemoteBotOlderOutcome, RemoteBotSessionFollower, RemoteBotStream, RemoteCallError,
};
use crate::transcript_rows::{BotChatActivityLevel, BotTranscriptRow, BotTranscriptRowOptions, bot_transcript_rows};
use crate::turns::{BotNoticeKind, BotPeerDirection, BotPeerMessageKind, BotTranscriptEntry};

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
    for entry in entries.iter().rev() {
        if let BotTranscriptEntry::Assistant { text, at: Some(at), .. } = entry
            && !text.trim().is_empty()
        {
            return Some(*at);
        }
    }
    None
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
        let count = self.prompt.as_ref()?.questions.len();
        let mut answers = self.answers.clone();
        answers.push(answer);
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
        outcome: String,
    },
    TakeHandoff,
    OpenHandoffAgain,
    FinishHandoffOnHost,
    AnswerAccess {
        choice: String,
    },
    ToggleAccessMenu,
    AnswerPlan {
        decision: String,
    },
    SelectQuestionOption {
        label: String,
    },
    ToggleQuestionCustom,
    SubmitQuestion,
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

    // ---- Sends -----------------------------------------------------------------------------

    /// Sends the composer's words and files, or answers the hand-off card with them. An error is
    /// what to tell the person; the draft then stays.
    fn send_draft(&mut self, queue: bool) -> Result<(), String> {
        if self.composer_blocked() {
            return Ok(());
        }
        if let Some(handoff) = self.handoff().cloned() {
            return self.answer_handoff_with_note(&handoff);
        }
        if self.nothing_to_send() {
            return Ok(());
        }
        if self.attachments.iter().any(|file| file.kind != "image" && file.kind != "text") {
            return Err("Bots take photos and text files for now.".to_owned());
        }
        if self.attachments.len() > MAX_ATTACHMENTS_PER_MESSAGE {
            return Err(format!("You can attach up to {MAX_ATTACHMENTS_PER_MESSAGE} files per message."));
        }
        let total_bytes =
            self.attachments.iter().fold(0usize, |acc, file| acc.saturating_add(estimate_attachment_bytes(file)));
        if total_bytes > MAX_ATTACHMENT_INLINE_BYTES {
            return Err("Attachments must total 16 MB or smaller.".to_owned());
        }
        let photo_count = self.attachments.iter().filter(|file| file.is_image()).count();
        if photo_count > 0 && !self.has_feature("bot-attachments-v1") {
            return Err(format!("Update Aiden on {} to send photos to {}.", self.host_name, self.bot_name));
        }
        if photo_count > MAX_REMOTE_BOT_PHOTOS {
            return Err(format!("You can send up to {MAX_REMOTE_BOT_PHOTOS} photos at a time."));
        }
        let draft = std::mem::take(&mut self.draft);
        let attachments = std::mem::take(&mut self.attachments);
        self.send(draft, attachments, queue);
        Ok(())
    }

    fn send(&mut self, draft: String, attachments: Vec<RemoteBotAttachment>, queue: bool) {
        let files = attachments.iter().filter(|file| file.kind == "text" && !file.data.is_empty());
        let full_text = files.fold(draft.clone(), |text, file| format!("{text}\n\n{}:\n{}", file.name, file.data));
        let images: Vec<RemoteBotAttachment> = attachments.iter().filter(|file| file.is_image()).cloned().collect();
        // The same draft sent again replays the unsettled request as it was, even if the Bot has
        // started running since and the composer now queues it.
        let retry = self.unsettled_send.take().filter(|send| send.full_text == full_text && send.images == images);
        let replayed = retry.is_some();
        let (key, body) = match retry {
            Some(send) => (send.key, send.body),
            None => {
                let mut body = serde_json::json!({ "text": full_text });
                if queue && self.offers_queue() {
                    body["whenBusy"] = Value::String("queue".to_owned());
                }
                (Self::new_key(), body)
            }
        };
        let seen = self.snapshot().map(arrivals).unwrap_or_default().into_iter().map(|(id, _)| id).collect();
        self.pending_sends.push(RemotePendingSend {
            request_id: key.clone(),
            text: full_text.clone(),
            seen,
            at: self.now_ms,
            queued: self.running(),
            accepted_at: None,
        });
        let uploaded = if replayed { images.len() } else { 0 };
        self.sends.push(SendOnItsWay {
            key: key.clone(),
            draft,
            attachments,
            full_text,
            body,
            uploaded,
            attachment_ids: Vec::new(),
        });
        self.continue_send(&key);
    }

    /// The send's next step: each photo on its own, then the message.
    fn continue_send(&mut self, key: &str) {
        let Some(send) = self.sends.iter_mut().find(|send| send.key == key) else { return };
        let (host_id, resource_id) = (self.host_id.clone(), self.bot_id.clone());
        if let Some(image) = send.images().get(send.uploaded) {
            let body = serde_json::json!({
                "name": image.name, "mimeType": image.mime_type, "kind": "image", "data": image.data,
            });
            let send_key = key.to_owned();
            self.outbox.push(RemoteBotChatEffect::UploadAttachment { host_id, resource_id, send_key, body });
            return;
        }
        if !send.attachment_ids.is_empty() {
            send.body["attachmentIds"] = serde_json::json!(send.attachment_ids);
        }
        let body = send.body.clone();
        self.outbox.push(RemoteBotChatEffect::BotSend { host_id, resource_id, idempotency_key: key.to_owned(), body });
    }

    /// One photo reached the host, under the id it gave it.
    pub fn on_photo_uploaded(
        &mut self,
        send_key: &str,
        result: Result<Option<String>, RemoteCallError>,
    ) -> Vec<RemoteBotChatEffect> {
        match result {
            Ok(id) => {
                if let Some(send) = self.sends.iter_mut().find(|send| send.key == send_key) {
                    send.uploaded += 1;
                    send.attachment_ids.extend(id);
                }
                self.continue_send(send_key);
            }
            Err(error) => {
                self.give_back(send_key);
                self.toast_failure(&error, "Aiden couldn’t send that photo.");
            }
        }
        self.absorb(Vec::new())
    }

    /// Whether the send under `key` still waits for its answer, so a refusal gives its words back.
    pub fn is_sending(&self, key: &str) -> bool {
        self.sends.iter().any(|send| send.key == key)
    }

    /// The echo leaves, and the words and files go back in the composer, before anything added since.
    fn give_back(&mut self, key: &str) -> Option<SendOnItsWay> {
        self.pending_sends.retain(|send| send.request_id != key);
        let index = self.sends.iter().position(|send| send.key == key)?;
        let send = self.sends.remove(index);
        self.draft = failed_send_draft(&send.draft, &self.draft);
        let since = std::mem::replace(&mut self.attachments, send.attachments.clone());
        self.attachments.extend(since);
        Some(send)
    }

    pub fn on_send_result(&mut self, key: &str, result: Result<(), RemoteCallError>) -> Vec<RemoteBotChatEffect> {
        match result {
            Ok(()) => {
                self.sends.retain(|send| send.key != key);
                let now = self.now_ms;
                if let Some(echo) = self.pending_sends.iter_mut().find(|send| send.request_id == key) {
                    echo.accepted_at = Some(now);
                }
                self.reload_if_waiting();
            }
            Err(error) => {
                if let Some(send) = self.give_back(key)
                    && error.outcome_unknown()
                {
                    let images = send.images().into_iter().cloned().collect();
                    self.unsettled_send =
                        Some(UnsettledSend { full_text: send.full_text, images, key: send.key, body: send.body });
                }
                self.toast_failure(&error, &format!("Aiden couldn’t send to {}.", self.bot_name));
            }
        }
        self.absorb(Vec::new())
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
        let Some(question) = self.pending_question().cloned() else { return };
        let Some(answers) = self.question.submit() else { return };
        let answers: Vec<Value> = answers.iter().map(BotQuestionAnswer::to_wire).collect();
        let wait_id = question.wait_id.clone();
        self.answering_question = Some(question);
        self.started(RemoteBotOperation::Answer);
        self.outbox.push(RemoteBotChatEffect::AnswerQuestion {
            host_id: self.host_id.clone(),
            resource_id: self.bot_id.clone(),
            item_id: wait_id.clone(),
            idempotency_key: Self::new_key(),
            body: serde_json::json!({ "version": 1, "promptId": wait_id, "cancelled": false, "answers": answers }),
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
            RemoteBotChatAction::AnswerHandoff { outcome } => {
                if let Some(handoff) = self.handoff().cloned()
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
            RemoteBotChatAction::AnswerAccess { choice } => {
                self.access_menu_open = false;
                let Some(request) = self.access_request().cloned() else { return };
                if self.is_busy(RemoteBotOperation::Access) {
                    return;
                }
                let wait_id = request.wait_id.clone();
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
            RemoteBotChatAction::AnswerPlan { decision } => {
                let Some(plan) = self.plan().cloned() else { return };
                let plan_id = plan.plan_id.clone();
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

type Cb<S> = crate::ActionCallback<S, RemoteBotChatAction>;

#[allow(clippy::too_many_arguments, reason = "view helper mirroring the React button props")]
fn button<S: 'static>(
    key: impl Into<String>,
    label: impl Into<String>,
    variant: Variant,
    size: Size,
    disabled: bool,
    cb: Cb<S>,
    action: RemoteBotChatAction,
    p: &Pal,
    t: &Type,
) -> El {
    Button::<S>::new(key, label)
        .variant(variant)
        .size(size)
        .disabled(disabled)
        .on_press(move |s: &mut S, _tx: &mut Tx| cb(s, action.clone()))
        .build(p, t)
}

fn styled(s: String, style: rune::TextStyle, color: rune::Color) -> El {
    rune::text(s).font(style).color(color)
}

fn plugin_name(id: &str) -> String {
    match id {
        "gmail" => "Gmail".to_owned(),
        "notion" => "Notion".to_owned(),
        other => {
            let mut chars = other.chars();
            match chars.next() {
                Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
                None => "App".to_owned(),
            }
        }
    }
}

/// A screen that takes the chat's place: why, and the one thing to do about it.
#[allow(clippy::too_many_arguments, reason = "mirrors the React component's props")]
fn empty_state<S: 'static>(
    key: &str,
    title: &str,
    description: String,
    action: Option<(&str, &str, Variant, RemoteBotChatAction)>,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let mut body = col().key(key.to_owned()).gap(6.0).child(styled(title.to_owned(), t.strong, p.text)).child(styled(
        description,
        t.small,
        p.text2,
    ));
    if let Some((key, label, variant, action)) = action {
        body = body.child(button(key, label, variant, Size::Medium, false, cb.clone(), action, p, t));
    }
    body
}

/// Host callback that renders the Bot's header avatar (with photo if present) given `working: bool`.
pub type RemoteBotAvatarRenderer = Rc<dyn Fn(bool) -> El>;

/// Host callback that renders a message body as Markdown given `(row_key, markdown_source, pal, typo)`.
pub type RemoteBotMarkdownRenderer = Rc<dyn Fn(&str, &str, &Pal, &Type) -> El>;

/// Host-supplied rendering hooks for [`remote_bot_chat_view_with_hooks`] (avatar/photo and Markdown).
#[derive(Default)]
pub struct RemoteBotChatViewHooks {
    /// Renders the Bot's header avatar (with photo if present) given `working: bool`.
    pub render_avatar: Option<RemoteBotAvatarRenderer>,
    /// Renders a message body as Markdown given `(row_key, markdown_source, pal, typo)`.
    pub render_markdown: Option<RemoteBotMarkdownRenderer>,
}

impl Clone for RemoteBotChatViewHooks {
    fn clone(&self) -> Self {
        Self { render_avatar: self.render_avatar.clone(), render_markdown: self.render_markdown.clone() }
    }
}

/// [`remote_bot_chat_view_with_hooks`] plus what the host mounts inside the composer.
#[allow(clippy::too_many_arguments, reason = "view function mirrors component props plus hooks")]
pub fn remote_bot_chat_view_with_composer<S: 'static>(
    state: &RemoteBotChatViewState,
    edits: &BotChatPaneEdits,
    edits_access: fn(&mut S) -> &mut BotChatPaneEdits,
    hooks: &RemoteBotChatViewHooks,
    mut composer: BotComposerExtras<S>,
    on_action: Cb<S>,
    on_text: crate::ActionCallback<S, BotPaneText>,
    p: &Pal,
    t: &Type,
) -> El {
    let mut root = col()
        .key("remote-bot-chat-view")
        .w_full()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .fill(p.window_base)
        .gap(8.0)
        .padding(12.0)
        .focusable(true);
    let all_bots = || Some(("rb-all-bots", "All Bots", Variant::Filled, RemoteBotChatAction::OpenBotList));
    let host = &state.host_name;

    if state.host_unpaired {
        let why = "Pair it again in Settings to use its Bots here.".to_owned();
        return root.child(empty_state(
            "rb-unpaired",
            "This device isn't paired anymore",
            why,
            all_bots(),
            &on_action,
            p,
            t,
        ));
    }
    if !state.shares_sessions() {
        let features: Vec<&str> = state.host_features.iter().map(String::as_str).collect();
        let why = remote_bot_session_gap_description(&features, host);
        let title = "This Bot's chat isn't shared";
        return root.child(empty_state("rb-not-shared", title, why, all_bots(), &on_action, p, t));
    }
    if state.follower.gone {
        let why =
            format!("This Bot may have been deleted on {host}, or this {} may no longer use it.", state.computer_noun);
        return root.child(empty_state("rb-gone", "Bot not found", why, all_bots(), &on_action, p, t));
    }
    let Some(session) = state.session() else {
        if let Some(failed) = &state.follower.failed {
            let title = "This chat didn’t open";
            let retry = Some(("rb-try-again", "Try again", Variant::Accent, RemoteBotChatAction::Reload));
            let body = empty_state("rb-open-failed", title, failed.clone(), retry, &on_action, p, t);
            return root.child(body.role("alert").label(title));
        }
        return root.child(el().key("rb-loading").role("status").label("Loading chat").child(styled(
            "Loading…".to_owned(),
            t.small,
            p.text2,
        )));
    };
    let snapshot = &session.snapshot;
    if snapshot.state == BotSessionState::NeedsModel {
        let title = format!("{} needs an AI model", state.bot_name);
        let why = format!("Choose a model for {} on {host}.", state.bot_name);
        return root.child(empty_state("rb-needs-model", &title, why, None, &on_action, p, t));
    }
    let running = snapshot.state.is_running();
    let paused = state.paused();

    // Header title (avatar/photo + "Planner on Studio") and Find / More actions.
    let avatar_el = match &hooks.render_avatar {
        Some(render) => el().key("rb-header-avatar").a11y_hidden().child(render(running)),
        None => el()
            .key("rb-header-avatar")
            .a11y_hidden()
            .size(22.0, 22.0)
            .circle()
            .fill(p.control)
            .items_center()
            .justify_center()
            .child(rune::icon(&aiden_icons::lucide::BOT, 12.0).color(p.text2)),
    };
    let cb_find = on_action.clone();
    let find_btn = Button::<S>::new("rb-find-open", "Find")
        .aria_label("Find in chat")
        .icon(&aiden_icons::lucide::SEARCH)
        .icon_only()
        .size(Size::Small)
        .variant(Variant::Bar)
        .on_press(move |s: &mut S, tx: &mut Tx| {
            open_find(tx, |action| cb_find(s, action));
        })
        .build(p, t);
    let mut header = row()
        .key("rb-header")
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .items_center()
        .child(avatar_el)
        .child(styled(state.bot_name.clone(), t.strong, p.text))
        .child(styled(format!("on {}", state.host_name), t.small, p.text3))
        .child(el().grow(1.0).min_w(0.0))
        .child(find_btn);
    if state.serves_handoffs() {
        let cb_open = on_action.clone();
        let label = format!("More for {}", state.bot_name);
        let menu_btn = Button::<S>::new("rb-more", "More")
            .aria_label(label)
            .icon(&aiden_icons::lucide::ELLIPSIS)
            .icon_only()
            .size(Size::Small)
            .variant(Variant::Bar)
            .disabled(state.is_busy(RemoteBotOperation::Pause))
            .on_press(move |s: &mut S, _tx: &mut Tx| {
                cb_open(s, RemoteBotChatAction::ToggleMoreMenu);
            })
            .build(p, t);
        header = header.child(menu_btn);
    }
    root = root.child(header);
    if state.serves_handoffs() && state.more_menu_open {
        let label = format!("More for {}", state.bot_name);
        let item_label = if paused { "Resume Bot" } else { "Pause Bot" };
        let cb_item = on_action.clone();
        let action = if paused { RemoteBotChatAction::Unpause } else { RemoteBotChatAction::Pause };
        root = root.child(crate::with_shadows(
            col()
                .key("rb-more-menu")
                .role("menu")
                .label(label)
                .gap(2.0)
                .padding(4.0)
                .radius(aiden_theme::generated::RADII.popover)
                .fill(p.popover)
                .border(1.0, p.border_field)
                .anchored("rb-more".to_owned(), Side::Bottom, Align::End, 4.0)
                .raise()
                .child(
                    el().key("rb-more-pause")
                        .role("menuitem")
                        .label(item_label)
                        .px(8.0)
                        .py(6.0)
                        .radius(aiden_theme::generated::RADII.control)
                        .hover_fill(p.list_hover)
                        .focusable(true)
                        .on_press(move |s: &mut S| cb_item(s, action.clone()))
                        .child(styled(item_label.to_owned(), t.small, p.text)),
                ),
            p.elevation.popover,
        ));
    }
    let (find_rows, find_total) = if state.find_open { state.find_row_matches() } else { (Vec::new(), 0) };
    let active_match_index = if find_total == 0 { 0 } else { state.find_match_index.min(find_total - 1) };
    let active_match_key = find_rows
        .iter()
        .find(|r| active_match_index >= r.start && active_match_index < r.start + r.count)
        .map(|r| r.row_key.clone());
    let scroll_for_index = |rows: &[RemoteFindRowMatches], idx: usize, tx: &mut Tx| {
        if let Some(row_match) = rows.iter().find(|r| idx >= r.start && idx < r.start + r.count) {
            tx.scroll_center_in_instant("remote-bot-transcript", format!("rb-{}", row_match.row_key));
            tx.scroll_center_in_instant("remote-bot-transcript", rb_match_highlight_key(idx));
        }
    };
    if state.find_open {
        let cb_find_text = on_text.clone();
        let cb_prev = on_action.clone();
        let cb_next = on_action.clone();
        let cb_close = on_action.clone();
        let cb_input_keys = on_action.clone();
        let return_focus_for_close = state.find_return_focus.clone();
        let return_focus_for_input = state.find_return_focus.clone();
        let rows_for_prev = find_rows.clone();
        let rows_for_next = find_rows.clone();
        let rows_for_input = find_rows.clone();
        let count_text = if state.find_query.trim().is_empty() {
            String::new()
        } else {
            format_remote_find_status(find_total, active_match_index)
        };
        let find_input = text_input(&edits.find_query, t.small)
            .key("rb-find-input")
            .role("searchbox")
            .label("Find in chat")
            .single_line()
            .grow(1.0)
            .min_w(0.0)
            .placeholder("Find in chat".to_owned(), p.text2)
            .color(p.text)
            .on_edit(edit_access(move |s: &mut S| &mut edits_access(s).find_query))
            .on_input_change(move |s: &mut S, _tx| {
                let value = edits_access(s).find_query.text.clone();
                cb_find_text(s, BotPaneText::FindQuery(value));
            })
            .on_input_key(move |s: &mut S, ev: &KeyEvent, tx: &mut Tx| {
                if ev.key == Key::Escape {
                    cb_input_keys(s, RemoteBotChatAction::CloseFind);
                    if let Some(target) = &return_focus_for_input {
                        tx.return_focus(target.clone(), tx.focus_visible());
                    }
                    return true;
                }
                let is_step_g = (matches!(ev.key, Key::Command('g' | 'G'))
                    || matches!(&ev.key, Key::Text(c) if c.eq_ignore_ascii_case("g")))
                    && (ev.mods.cmd || ev.mods.ctrl)
                    && !ev.mods.alt;
                if ev.key == Key::Enter || is_step_g {
                    let forward = !ev.mods.shift;
                    cb_input_keys(
                        s,
                        if forward { RemoteBotChatAction::FindNext } else { RemoteBotChatAction::FindPrevious },
                    );
                    if find_total > 0 {
                        let next_idx = if forward {
                            (active_match_index + 1) % find_total
                        } else if active_match_index == 0 {
                            find_total - 1
                        } else {
                            active_match_index - 1
                        };
                        scroll_for_index(&rows_for_input, next_idx, tx);
                    }
                    return true;
                }
                false
            });
        let prev_btn = Button::<S>::new("rb-find-prev", "Previous")
            .aria_label("Previous match")
            .variant(Variant::Transparent)
            .size(Size::Small)
            .disabled(find_total == 0)
            .on_press(move |s: &mut S, tx: &mut Tx| {
                cb_prev(s, RemoteBotChatAction::FindPrevious);
                if find_total > 0 {
                    let next_idx = if active_match_index == 0 { find_total - 1 } else { active_match_index - 1 };
                    scroll_for_index(&rows_for_prev, next_idx, tx);
                }
            })
            .build(p, t);
        let next_btn = Button::<S>::new("rb-find-next", "Next")
            .aria_label("Next match")
            .variant(Variant::Transparent)
            .size(Size::Small)
            .disabled(find_total == 0)
            .on_press(move |s: &mut S, tx: &mut Tx| {
                cb_next(s, RemoteBotChatAction::FindNext);
                if find_total > 0 {
                    let next_idx = (active_match_index + 1) % find_total;
                    scroll_for_index(&rows_for_next, next_idx, tx);
                }
            })
            .build(p, t);
        let close_btn = Button::<S>::new("rb-find-close", "Close")
            .aria_label("Close find")
            .variant(Variant::Transparent)
            .size(Size::Small)
            .on_press(move |s: &mut S, tx: &mut Tx| {
                cb_close(s, RemoteBotChatAction::CloseFind);
                if let Some(target) = &return_focus_for_close {
                    tx.return_focus(target.clone(), tx.focus_visible());
                }
            })
            .build(p, t);
        root = root.child(
            row()
                .key("rb-find-bar")
                .role("search")
                .label("Find in chat")
                .items_center()
                .gap(6.0)
                .px(8.0)
                .py(4.0)
                .radius(aiden_theme::generated::RADII.control)
                .fill(p.control)
                .child(find_input)
                .child(el().key("rb-find-count").role("status").child(styled(count_text, t.small, p.text2)))
                .child(prev_btn)
                .child(next_btn)
                .child(close_btn),
        );
    }

    // Reconnecting notice and Load older row above the transcript.
    if state.follower.stream == RemoteBotStream::Waiting {
        root = root.child(el().key("rb-reconnecting").role("status").child(styled(
            format!("Reconnecting to {}…", state.host_name),
            t.small,
            p.text3,
        )));
    }
    if session.has_older {
        if state.older_on_host_only {
            root = root.child(styled(
                format!("Older messages are on {}. Update Aiden there to see them here.", state.host_name),
                t.small,
                p.text3,
            ));
        } else {
            let cb = on_action.clone();
            root = root.child(button(
                "rb-load-older",
                "Load older messages",
                Variant::Muted,
                Size::Small,
                state.follower.loading_older(),
                cb,
                RemoteBotChatAction::LoadOlder,
                p,
                t,
            ));
        }
    }

    // ---- Transcript -----------------------------------------------------------------------
    let rows = state.transcript_rows();
    let find_query_active =
        (state.find_open && !state.find_query.trim().is_empty()).then_some(state.find_query.as_str());
    let row_match_start =
        |key: &str| -> Option<usize> { find_rows.iter().find(|r| r.row_key == key && r.count > 0).map(|r| r.start) };
    let mut transcript = col()
        .key("remote-bot-transcript")
        .role("region")
        .label("Chat")
        .focusable(true)
        .tab_index(-1)
        .w_full()
        .min_w(0.0)
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: true })
        .gap(6.0);
    for row_item in &rows {
        match row_item {
            BotTranscriptRow::User { id, text: body } => {
                let row_key = format!("u-{id}");
                let matched = active_match_key.as_deref() == Some(row_key.as_str());
                let find_ctx =
                    find_query_active.zip(row_match_start(&row_key)).map(|(q, start)| (q, start, active_match_index));
                transcript = transcript
                    .child(message_row(state, &row_key, body, "You", true, matched, find_ctx, hooks, &on_action, p, t));
            }
            BotTranscriptRow::Assistant { id, text: body, streaming } => {
                let key = format!("a-{id}");
                let matched = active_match_key.as_deref() == Some(key.as_str());
                let find_ctx =
                    find_query_active.zip(row_match_start(&key)).map(|(q, start)| (q, start, active_match_index));
                transcript = transcript.child(if *streaming {
                    render_message_body(&format!("rb-{key}"), body, false, matched, find_ctx, hooks, p, t)
                } else {
                    message_row(state, &key, body, &state.bot_name, false, matched, find_ctx, hooks, &on_action, p, t)
                });
            }
            BotTranscriptRow::Recap { id, steps, .. } => {
                let summary = if steps.len() == 1 {
                    steps[0].label.clone()
                } else {
                    let labels: Vec<&str> = steps.iter().map(|s| s.label.as_str()).collect();
                    format!("{} steps · {}", steps.len(), labels.join(", "))
                };
                transcript = transcript
                    .child(el().key(format!("rb-recap-{id}")).role("note").child(styled(summary, t.small, p.text3)));
            }
            BotTranscriptRow::Peer { id, direction, peer_name, message_kind, .. } => {
                let kind = match message_kind {
                    BotPeerMessageKind::Result => "Exchange update",
                    BotPeerMessageKind::Fyi => "FYI",
                    BotPeerMessageKind::Request => "Request",
                    BotPeerMessageKind::Question => "Question",
                    BotPeerMessageKind::Status => "Status",
                };
                let way = if direction == &BotPeerDirection::Sent { "to" } else { "from" };
                let line = styled(format!("{kind} {way} {peer_name}"), t.small, p.text2);
                transcript = transcript.child(el().key(format!("rb-peer-{id}")).role("note").child(line));
            }
            BotTranscriptRow::Routine { id, label, text: body } => {
                let key = format!("routine-{id}");
                let find_ctx =
                    find_query_active.zip(row_match_start(&key)).map(|(q, start)| (q, start, active_match_index));
                let node = col().key(format!("rb-{key}")).child(styled(label.clone(), t.small, p.text2)).child(styled(
                    body.clone(),
                    t.regular,
                    p.text,
                ));
                transcript = transcript.child(apply_remote_find_highlights(node, find_ctx, p));
            }
            BotTranscriptRow::Queued { id, submission_id, text: body } => {
                let mut r = row()
                    .key(format!("rb-queued-{id}"))
                    .gap(8.0)
                    .items_center()
                    .child(styled(body.clone(), t.small, p.text3))
                    .child(styled("Queued".to_owned(), t.small, p.text3));
                if state.offers_queue() {
                    let cb = on_action.clone();
                    let sid = submission_id.clone();
                    let rm = button(
                        format!("rb-queued-remove-{submission_id}"),
                        "Remove",
                        Variant::Transparent,
                        Size::Small,
                        state.removing_queued.contains(submission_id),
                        cb,
                        RemoteBotChatAction::RemoveQueued { submission_id: sid },
                        p,
                        t,
                    )
                    .label(format!("Remove queued message: {body}"));
                    r = r.child(rm);
                }
                transcript = transcript.child(r);
            }
            BotTranscriptRow::Failed { id, retry_text, error_message } => {
                let mut children: Vec<El> = vec![styled(
                    error_message.clone().unwrap_or_else(|| crate::chat_pane::BOT_FAILED_TURN_TEXT.to_owned()),
                    t.small,
                    p.status(Tone::Red).ink,
                )];
                if let Some(retry_text) = retry_text {
                    let cb = on_action.clone();
                    let fid = id.clone();
                    let text = retry_text.clone();
                    children.push(button(
                        format!("rb-retry-{id}"),
                        "Retry",
                        Variant::Filled,
                        Size::Small,
                        false,
                        cb,
                        RemoteBotChatAction::RetryFailed { failed_id: fid, text },
                        p,
                        t,
                    ));
                }
                transcript = transcript.child(row().key(format!("rb-f-{id}")).gap(8.0).children(children));
            }
            BotTranscriptRow::Image { id, name, data, .. } => {
                if data.is_empty() {
                    transcript = transcript.child(styled(name.clone(), t.small, p.text2).key(format!("rb-img-{id}")));
                } else if let Some(image) = state.shared_images.get(id) {
                    let mut picture = el()
                        .key(format!("rb-img-{id}"))
                        .role("img")
                        .label(name.clone())
                        .squircle(aiden_theme::generated::RADII.card)
                        .pixels(image.pixels());
                    if let Some([w, h]) = image.size() {
                        let (w, h) = ((w as f32).max(1.0), (h as f32).max(1.0));
                        let scale = (320.0 / w).min(240.0 / h).min(1.0);
                        picture = picture.w(w * scale).h(h * scale);
                    } else {
                        picture = picture.size(160.0, 120.0);
                    }
                    transcript = transcript.child(picture);
                } else {
                    transcript = transcript.child(
                        row()
                            .key(format!("rb-img-{id}"))
                            .role("img")
                            .label(name.clone())
                            .items_center()
                            .gap(6.0)
                            .px(10.0)
                            .py(8.0)
                            .radius(aiden_theme::generated::RADII.control)
                            .fill(p.control)
                            .border(1.0, p.border_field)
                            .child(rune::icon(&aiden_icons::lucide::IMAGE, 16.0).color(p.text2).a11y_hidden())
                            .child(styled(name.clone(), t.small, p.text2)),
                    );
                }
            }
            BotTranscriptRow::MemoryUpdate { id } => {
                transcript = transcript.child(
                    button(
                        format!("rb-mem-{id}"),
                        "Memory updated",
                        Variant::Transparent,
                        Size::Small,
                        false,
                        on_action.clone(),
                        RemoteBotChatAction::OpenMemory,
                        p,
                        t,
                    )
                    .label("Memory updated. Open Memory"),
                );
            }
            BotTranscriptRow::RoutineProposal { id, proposal, status, .. } => {
                let proposal_id = json_str(proposal, "proposalId").unwrap_or_default();
                let name = json_str(proposal, "name").unwrap_or_default();
                let prompt = json_str(proposal, "prompt").unwrap_or_default();
                let label_when = json_str(proposal, "label").unwrap_or_default();
                let receipt = state.proposal_receipts.get(&proposal_id);
                let effective_status = receipt.map(|r| r.status.as_str()).unwrap_or(status.as_str());
                let is_pending = effective_status == "pending";
                if effective_status == "accepted" {
                    transcript =
                        transcript.child(row().key(format!("rb-receipt-{id}")).gap(6.0).items_center().child(styled(
                            format!("Added {name} · {label_when}"),
                            t.small,
                            p.text2,
                        )));
                } else if effective_status == "dismissed" {
                    transcript =
                        transcript.child(row().key(format!("rb-receipt-{id}")).gap(6.0).items_center().child(styled(
                            format!("Not added: {name}"),
                            t.small,
                            p.text2,
                        )));
                } else if is_pending {
                    let busy = state.proposal_busy.contains(&proposal_id);
                    let cb_add = on_action.clone();
                    let pid = proposal_id.clone();
                    let cb_not = on_action.clone();
                    let pid2 = proposal_id.clone();
                    let add = button(
                        format!("rb-proposal-add-{id}"),
                        "Add",
                        Variant::Accent,
                        Size::Small,
                        busy,
                        cb_add,
                        RemoteBotChatAction::RespondProposal { proposal_id: pid, decision: "accept".to_owned() },
                        p,
                        t,
                    );
                    let not_now = button(
                        format!("rb-proposal-not-now-{id}"),
                        "Not now",
                        Variant::Transparent,
                        Size::Small,
                        busy,
                        cb_not,
                        RemoteBotChatAction::RespondProposal { proposal_id: pid2, decision: "dismiss".to_owned() },
                        p,
                        t,
                    );
                    let card = col()
                        .key(format!("rb-proposal-{id}"))
                        .role("group")
                        .label(format!("Routine suggestion: {name}"))
                        .w_full()
                        .min_w(0.0)
                        .gap(6.0)
                        .padding(12.0)
                        .radius(aiden_theme::generated::RADII.card)
                        .fill(p.popover)
                        .border(1.0, p.border_field)
                        .child(styled("Add a routine?".to_owned(), t.strong, p.text))
                        .child(styled(format!("{name} · {label_when}"), t.small, p.text))
                        .child(styled(prompt, t.small, p.text2))
                        .child(row().gap(8.0).child(not_now).child(add));
                    transcript = transcript.child(card);
                }
            }
            BotTranscriptRow::Connect { id, card } => {
                transcript = transcript.child(remote_connect_card(state, id, card, &on_action, p, t));
            }
            BotTranscriptRow::Stopped { id } => {
                transcript = transcript.child(el().key(format!("rb-stopped-{id}")).role("note").child(styled(
                    "You stopped this reply.".to_owned(),
                    t.small,
                    p.text3,
                )));
            }
            BotTranscriptRow::HandoffResult { id, text: body, note, .. } => {
                let mut node =
                    col().key(format!("rb-handoff-result-{id}")).child(styled(body.clone(), t.regular, p.text));
                if let Some(note) = note {
                    node = node.child(styled(note.clone(), t.small, p.text2));
                }
                transcript = transcript.child(node);
            }
            BotTranscriptRow::Notice { id, notice } => {
                let line = match notice {
                    BotNoticeKind::SessionReset => "This conversation was reset.",
                    BotNoticeKind::Interrupted => BOT_INTERRUPTED_TEXT,
                };
                transcript = transcript.child(styled(line.to_owned(), t.small, p.text3).key(format!("rb-notice-{id}")));
            }
            // A paired host sends none of this Mac's own kinds (recaps, files, suggestions).
            _ => {}
        }
    }
    // Pending echoes (only when not queued; queued echoes appear as queued rows).
    for send in &state.pending_sends {
        if send.queued {
            transcript = transcript.child(
                row()
                    .key(format!("rb-pending-queued-{}", send.request_id))
                    .gap(6.0)
                    .items_center()
                    .child(styled(send.text.clone(), t.small, p.text3))
                    .child(styled("Queued".to_owned(), t.small, p.text3)),
            );
        } else {
            transcript = transcript.child(el().key(format!("rb-pending-send-{}", send.request_id)).child(styled(
                send.text.clone(),
                t.regular,
                p.text,
            )));
        }
    }
    root = root.child(transcript);

    if let Some(activity) = state.status_activity() {
        let word = activity_word(&activity.phase, activity.app.as_deref(), state.activity_wording());
        let mut line = word.clone();
        if let Some(elapsed) = elapsed_label(activity.started_at, state.now_ms) {
            line.push_str(&format!(" · {elapsed}"));
        }
        root = root.child(row().key("rb-status-line").role("group").label(word).child(styled(line, t.small, p.text2)));
        if let Some(note) = still_going_text(&activity.phase, activity.started_at, activity.started_at, state.now_ms) {
            root = root.child(el().key("rb-still-going").role("note").child(styled(note.to_owned(), t.small, p.text3)));
        }
    }
    // A plan the person approved: its checklist, and Stop.
    if let Some(plan) = state.plan().filter(|plan| plan.status != "pending") {
        root = root.child(remote_active_plan(state, plan, &on_action, p, t));
    }
    if paused {
        let title = format!("{} is paused.", state.bot_name);
        let resume = button(
            "rb-resume-btn",
            "Resume",
            Variant::Accent,
            Size::Small,
            state.is_busy(RemoteBotOperation::Pause),
            on_action.clone(),
            RemoteBotChatAction::Unpause,
            p,
            t,
        );
        root = root.child(
            col()
                .key("rb-paused-card")
                .role("group")
                .label(title.clone())
                .w_full()
                .min_w(0.0)
                .gap(6.0)
                .padding(12.0)
                .radius(aiden_theme::generated::RADII.card)
                .fill(p.popover)
                .border(1.0, p.border_field)
                .child(styled(title, t.strong, p.text))
                .child(styled(
                    format!("{} won’t reply or run routines until you resume it.", state.bot_name),
                    t.small,
                    p.text2,
                ))
                .child(resume),
        );
    }
    if snapshot.state.is_interrupted() {
        root = root.child(remote_interrupted_card(state, &snapshot.state, &on_action, p, t));
    }

    // ---- Needs-you slot -------------------------------------------------------------------
    let current_key = state.current_slot_key();
    if let Some((index, count)) = state.slot_position() {
        let cb_prev = on_action.clone();
        let cb_next = on_action.clone();
        let prev = button(
            "rb-slot-prev",
            "Previous",
            Variant::Transparent,
            Size::Small,
            false,
            cb_prev,
            RemoteBotChatAction::NeedsYouPrevious,
            p,
            t,
        );
        let next = button(
            "rb-slot-next",
            "Next",
            Variant::Transparent,
            Size::Small,
            false,
            cb_next,
            RemoteBotChatAction::NeedsYouNext,
            p,
            t,
        );
        root = root.child(
            row()
                .key("rb-needs-you-header")
                .role("navigation")
                .label("Needs you")
                .items_center()
                .gap(8.0)
                .child(styled(format!("Needs you · {} of {count}", index + 1), t.small, p.text2))
                .child(row().gap(4.0).child(prev).child(next)),
        );
    }
    let card = current_key.as_deref().and_then(|key| {
        if let Some(id) = key.strip_prefix("handoff:") {
            state.handoff().filter(|h| h.wait_id == id).map(|h| remote_handoff_card(state, h, &on_action, p, t))
        } else if let Some(id) = key.strip_prefix("approval:") {
            state.approval().filter(|a| a.wait_id == id).map(|a| remote_approval_card(state, a, &on_action, p, t))
        } else if let Some(id) = key.strip_prefix("access:") {
            state.access_request().filter(|a| a.wait_id == id).map(|a| remote_access_card(state, a, &on_action, p, t))
        } else if key.starts_with("plan:") {
            state.pending_plan().map(|plan| remote_plan_card(state, plan, &on_action, p, t))
        } else {
            None
        }
    });
    let attention = card.map(|c| col().key("rb-needs-you-slot").gap(6.0).child(c)).or_else(|| {
        state
            .approval_status
            .as_ref()
            .map(|(s, _)| el().key("rb-approval-status").role("status").child(styled(s.clone(), t.small, p.text2)))
    });
    if let Some(banners) = crate::needs_you_banner_stack("remote-bot-composer-banner-stack", attention, p, t) {
        root = root.child(banners);
    }
    if state.question_on_show() {
        if let Some(q) = state.question_on_card() {
            let answering = state.is_busy(RemoteBotOperation::Answer);
            let mut qcard = col()
                .key("rb-question-card")
                .w_full()
                .min_w(0.0)
                .gap(6.0)
                .padding(12.0)
                .radius(aiden_theme::generated::RADII.card)
                .fill(p.popover)
                .border(1.0, p.border_field);
            qcard = qcard.child(el().key("rb-question-title").role("heading").label(q.question.clone()).child(styled(
                q.question.clone(),
                t.strong,
                p.text,
            )));
            for option in &q.options {
                let selected = state.question.selected.contains(&option.label);
                let cb = on_action.clone();
                let label = option.label.clone();
                let name = match &option.description {
                    Some(desc) => format!("{} {desc}", option.label),
                    None => option.label.clone(),
                };
                let opt = button(
                    format!("rb-question-option-{}", option.label),
                    option.label.clone(),
                    if selected { Variant::Accent } else { Variant::Muted },
                    Size::Small,
                    answering,
                    cb,
                    RemoteBotChatAction::SelectQuestionOption { label },
                    p,
                    t,
                )
                .label(name)
                .checked(selected);
                qcard = qcard.child(opt);
            }
            let cb_custom = on_action.clone();
            qcard = qcard.child(button(
                "rb-question-custom-toggle",
                "Type your own answer",
                Variant::Transparent,
                Size::Small,
                answering,
                cb_custom,
                RemoteBotChatAction::ToggleQuestionCustom,
                p,
                t,
            ));
            if state.question.custom_open {
                let cb_text = on_text.clone();
                let input = text_input(&edits.question_custom, t.regular)
                    .key("rb-question-custom")
                    .label(format!("Custom answer for {}", q.question))
                    .color(p.text)
                    .on_edit(edit_access(move |s: &mut S| &mut edits_access(s).question_custom))
                    .on_input_change(move |s: &mut S, _tx| {
                        let value = edits_access(s).question_custom.text.clone();
                        cb_text(s, BotPaneText::QuestionCustom(value));
                    });
                qcard = qcard.child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .px(10.0)
                        .py(6.0)
                        .radius(aiden_theme::generated::RADII.control)
                        .fill(p.input)
                        .border(1.0, p.border_field)
                        .child(input.w_full().min_w(0.0)),
                );
            }
            let more = state.pending_question().is_some_and(|prompt| state.question.index + 1 < prompt.questions.len());
            let cb_submit = on_action.clone();
            qcard = qcard.child(button(
                "rb-question-submit",
                if more { "Next" } else { "Submit" },
                Variant::Accent,
                Size::Small,
                state.question.answer().is_none() || answering,
                cb_submit,
                RemoteBotChatAction::SubmitQuestion,
                p,
                t,
            ));
            root = root.child(qcard);
            let cb_stop = on_action.clone();
            root = root.child(button(
                "rb-question-stop",
                "Stop",
                Variant::Filled,
                Size::Small,
                false,
                cb_stop,
                RemoteBotChatAction::Stop,
                p,
                t,
            ));
        }
    } else {
        if let Some(msg) = state.composer_readiness_message()
            && state.composer_blocked()
        {
            root = root.child(el().key("rb-composer-readiness").role("status").child(styled(msg, t.small, p.text2)));
        }
        let placeholder = state.composer_placeholder();
        let cb_text = on_text.clone();
        let blocked = state.composer_blocked();
        let has_handoff = state.handoff().is_some();
        let offers_queue = state.offers_queue();
        let (cb_enter, cb_escape, cb_command) = (on_action.clone(), on_action.clone(), on_action.clone());
        let (escape_stops, approval_keys) = (state.escape_stops(), state.approval_keys());
        // ⌘↩ answers an approval first when one can be allowed here.
        let queues = running && offers_queue && !blocked && !has_handoff && !state.approval_shortcut_offered(true);
        let input = text_input(&edits.composer, t.regular)
            .key("rb-composer")
            .role("textbox")
            .label(placeholder.clone())
            .placeholder(placeholder, p.text2)
            .color(p.text)
            .on_edit(edit_access(move |s: &mut S| &mut edits_access(s).composer))
            .on_input_change(move |s: &mut S, _tx| {
                let value = edits_access(s).composer.text.clone();
                cb_text(s, BotPaneText::Composer(value));
            })
            .on_submit(move |s: &mut S, _tx: &mut Tx| {
                if blocked {
                    return;
                }
                let action = if has_handoff {
                    RemoteBotChatAction::Send
                } else if running {
                    if !offers_queue {
                        return;
                    }
                    RemoteBotChatAction::Queue
                } else {
                    RemoteBotChatAction::Send
                };
                cb_enter(s, action);
            });
        let input = composer.attach(input, move |s: &mut S, ev: &KeyEvent, tx: &mut Tx| {
            // Heard before the field, which would give up the keyboard on Escape.
            if ev.key == Key::Escape && escape_stops && box_is_empty(&edits_access(s).composer) {
                cb_escape(s, RemoteBotChatAction::Stop);
                return true;
            }
            let action = match approval_keys.as_ref().and_then(|keys| keys.answer(ev)) {
                Some((wait_id, allow)) => RemoteBotChatAction::ApprovalShortcut { wait_id, allow },
                None if queues && approval_key(ev) == Some(true) => RemoteBotChatAction::Queue,
                None => return false,
            };
            // A key still held down was pressed for something else than this card.
            if !tx.key_repeat() {
                cb_command(s, action);
            }
            true
        });
        if let Some(palette) = composer.palette.take() {
            root = root.child(palette);
        }
        let mut composer_card = composer
            .mount_card(col().key("rb-composer-card"))
            .w_full()
            .min_w(0.0)
            .radius(aiden_theme::generated::RADII.card)
            .fill(p.input)
            .border(1.0, p.border_field)
            .px(12.0)
            .py(10.0)
            .gap(8.0)
            .child(input.w_full().min_w(0.0));
        match state.attachments.len() {
            0 => {}
            1 => composer_card = composer_card.child(styled("1 attachment is ready.".to_owned(), t.small, p.text2)),
            count => {
                composer_card = composer_card.child(styled(format!("{count} attachments are ready."), t.small, p.text2))
            }
        }
        if !state.attachments.is_empty() {
            let mut chips = row().key("rb-attachments").w_full().min_w(0.0).flex_wrap().gap(6.0).items_center();
            for (index, att) in state.attachments.iter().enumerate() {
                let cb_rm = on_action.clone();
                chips = chips.child(
                    row()
                        .key(format!("rb-attachment-{index}"))
                        .items_center()
                        .gap(4.0)
                        .px(6.0)
                        .py(2.0)
                        .radius(aiden_theme::generated::RADII.pill)
                        .fill(p.control)
                        .child(styled(att.name.clone(), t.small, p.text))
                        .child(
                            Button::<S>::new(format!("rb-attachment-remove-{index}"), "Remove")
                                .aria_label(format!("Remove {}", att.name))
                                .size(Size::Small)
                                .variant(Variant::Transparent)
                                .on_press(move |s: &mut S, _tx: &mut Tx| {
                                    cb_rm(s, RemoteBotChatAction::RemoveAttachment { index });
                                })
                                .build(p, t),
                        ),
                );
            }
            composer_card = composer_card.child(chips);
        }
        let nothing_to_send = state.nothing_to_send();
        let mut actions = row().key("rb-composer-actions").gap(6.0).items_center();
        let cb_attach = on_action.clone();
        actions = actions.child(
            Button::<S>::new("rb-attach", "Attach")
                .aria_label("Attach files")
                .icon(&aiden_icons::lucide::PLUS)
                .size(Size::Small)
                .variant(Variant::Transparent)
                .disabled(blocked)
                .on_press(move |s: &mut S, _tx: &mut Tx| cb_attach(s, RemoteBotChatAction::PickAttachments))
                .build(p, t),
        );
        if running && !has_handoff {
            if offers_queue {
                let cb_busy = on_action.clone();
                let can_send = !blocked && !nothing_to_send;
                let press = move |s: &mut S| cb_busy(s, RemoteBotChatAction::Queue);
                actions = actions.child(queue_button("rb", can_send, press, p, t));
            }
            let cb_stop = on_action.clone();
            actions = actions.child(
                Button::<S>::new("rb-stop-generating", "Stop")
                    .aria_label("Stop generating")
                    .icon(&aiden_icons::lucide::SQUARE)
                    .icon_only()
                    .size(Size::Small)
                    .variant(Variant::Filled)
                    .on_press(move |s: &mut S, _tx: &mut Tx| cb_stop(s, RemoteBotChatAction::Stop))
                    .build(p, t),
            );
        } else {
            let cb_send = on_action.clone();
            let disabled = blocked || (nothing_to_send && !has_handoff);
            actions = actions.child(button(
                "rb-send",
                "Send message",
                Variant::Accent,
                Size::Small,
                disabled,
                cb_send,
                RemoteBotChatAction::Send,
                p,
                t,
            ));
        }
        // The composer's send answers the card, so Stop lives here while it waits.
        if running && has_handoff {
            actions = actions.child(button(
                "rb-handoff-stop",
                "Stop",
                Variant::Filled,
                Size::Small,
                false,
                on_action.clone(),
                RemoteBotChatAction::Stop,
                p,
                t,
            ));
        }
        composer_card = composer_card.child(actions);
        root = root.child(composer_card);
    }

    if !state.toasts.is_empty() {
        let mut stack = col().key("rb-toasts").gap(2.0);
        for (i, (_, msg)) in state.toasts.iter().enumerate() {
            stack = stack.child(el().key(format!("rb-toast-{i}")).child(styled(msg.clone(), t.small, p.text)));
        }
        root = root.child(stack);
    }

    // Keyboard shortcuts on the root: ⌘F / Ctrl+F opens Find, ⌘G / ⇧⌘G steps Find, Escape closes
    // Find (returning focus without scrolling), and ⌘⌫ denies / ⌘↩ allows an approval when offered.
    let cb_keys = on_action.clone();
    let approval_keys = state.approval_keys();
    let find_open = state.find_open;
    let return_focus_for_esc = state.find_return_focus.clone();
    let rows_for_root_g = find_rows;
    root = root.on_key(move |s: &mut S, ev: &KeyEvent, tx: &mut Tx| {
        if ev.key == Key::Escape && find_open {
            cb_keys(s, RemoteBotChatAction::CloseFind);
            if let Some(target) = &return_focus_for_esc {
                tx.return_focus(target.clone(), tx.focus_visible());
            }
            return true;
        }
        let is_find =
            matches!(ev.key, Key::Command('f' | 'F')) || matches!(&ev.key, Key::Text(c) if c.eq_ignore_ascii_case("f"));
        if is_find && (ev.mods.cmd || ev.mods.ctrl) && !ev.mods.alt && !ev.mods.shift {
            open_find(tx, |action| cb_keys(s, action));
            return true;
        }
        let is_step_g = (matches!(ev.key, Key::Command('g' | 'G'))
            || matches!(&ev.key, Key::Text(c) if c.eq_ignore_ascii_case("g")))
            && (ev.mods.cmd || ev.mods.ctrl)
            && !ev.mods.alt;
        if find_open && is_step_g {
            let forward = !ev.mods.shift;
            cb_keys(s, if forward { RemoteBotChatAction::FindNext } else { RemoteBotChatAction::FindPrevious });
            if find_total > 0 {
                let next_idx = if forward {
                    (active_match_index + 1) % find_total
                } else if active_match_index == 0 {
                    find_total - 1
                } else {
                    active_match_index - 1
                };
                if let Some(row_match) =
                    rows_for_root_g.iter().find(|r| next_idx >= r.start && next_idx < r.start + r.count)
                {
                    tx.scroll_center_in_instant("remote-bot-transcript", format!("rb-{}", row_match.row_key));
                    tx.scroll_center_in_instant("remote-bot-transcript", rb_match_highlight_key(next_idx));
                }
            }
            return true;
        }
        let Some((wait_id, allow)) = approval_keys.as_ref().and_then(|keys| keys.answer(ev)) else { return false };
        // A key still held down was pressed for something else than this card.
        if !tx.key_repeat() {
            cb_keys(s, RemoteBotChatAction::ApprovalShortcut { wait_id, allow });
        }
        true
    });
    root
}

fn apply_remote_find_highlights(el: El, find_ctx: Option<(&str, usize, usize)>, p: &Pal) -> El {
    let Some((query, start, active)) = find_ctx else { return el };
    let query = query.to_owned();
    let warning = p.support[2];
    let match_bg = warning.fill.alpha(warning.fill.a * 0.28);
    let cursor = Cell::new(start);
    el.highlight_texts(move |s| {
        let remaining = REMOTE_FIND_MATCH_LIMIT.saturating_sub(cursor.get());
        if remaining == 0 {
            return Vec::new();
        }
        let ranges = find_remote_text_matches(s, &query, remaining);
        let mut out = Vec::with_capacity(ranges.len());
        for range in ranges {
            let idx = cursor.get();
            cursor.set(idx + 1);
            let mut hl = if idx == active {
                TextHighlight::new(range, warning.fill).color(warning.foreground)
            } else {
                TextHighlight::new(range, match_bg)
            };
            hl = hl.radius(0.0).pad(0.0).vpad(0.0).key(rb_match_highlight_key(idx));
            out.push(hl);
        }
        out
    })
}

#[allow(clippy::too_many_arguments, reason = "message body carries bubble role, find highlight context, and hooks")]
fn render_message_body(
    key: &str,
    body: &str,
    is_user: bool,
    matched: bool,
    find_ctx: Option<(&str, usize, usize)>,
    hooks: &RemoteBotChatViewHooks,
    p: &Pal,
    t: &Type,
) -> El {
    let content = if !is_user && let Some(render_md) = &hooks.render_markdown {
        render_md(key, body, p, t)
    } else {
        styled(body.to_owned(), t.regular, p.text)
    };
    let content = apply_remote_find_highlights(content, find_ctx, p);
    let mut node = el().key(key.to_owned()).child(content);
    if is_user {
        node = node.px(12.0).py(8.0).squircle(aiden_theme::generated::RADII.card).fill(if matched {
            p.list_selection
        } else {
            p.control
        });
    } else if matched {
        node = node.px(6.0).py(4.0).radius(aiden_theme::generated::RADII.xs).fill(p.list_selection);
    }
    node
}

/// One message, with its Copy and Reply.
#[allow(clippy::too_many_arguments, reason = "message row carries bubble role, match highlight and hooks")]
fn message_row<S: 'static>(
    state: &RemoteBotChatViewState,
    id: &str,
    body: &str,
    from: &str,
    is_user: bool,
    matched: bool,
    find_ctx: Option<(&str, usize, usize)>,
    hooks: &RemoteBotChatViewHooks,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let open = state.message_menu.as_deref() == Some(id);
    let toggle = RemoteBotChatAction::MessageMenuToggle { id: (!open).then(|| id.to_owned()) };
    let cb_menu = cb.clone();
    let trigger = Button::<S>::new(format!("rb-message-actions-{id}"), "Message actions")
        .aria_label(format!("Message actions for {from}’s message"))
        .icon(&aiden_icons::lucide::ELLIPSIS)
        .icon_only()
        .size(Size::Small)
        .variant(Variant::Transparent)
        .on_press(move |s: &mut S, _tx: &mut Tx| cb_menu(s, toggle.clone()))
        .build(p, t);
    let mut line = row()
        .key(format!("rb-message-{id}"))
        .gap(6.0)
        .items_start()
        .child(render_message_body(&format!("rb-{id}"), body, is_user, matched, find_ctx, hooks, p, t))
        .child(trigger);
    if open {
        let item = |label: &'static str, action: RemoteBotChatAction| {
            let cb = cb.clone();
            el().key(format!("rb-message-{}-{id}", label.to_lowercase()))
                .role("menuitem")
                .label(label)
                .px(8.0)
                .py(6.0)
                .radius(aiden_theme::generated::RADII.control)
                .hover_fill(p.list_hover)
                .focusable(true)
                .on_press(move |s: &mut S| cb(s, action.clone()))
                .child(styled(label.to_owned(), t.small, p.text))
        };
        line = line.child(crate::with_shadows(
            col()
                .key(format!("rb-message-menu-{id}"))
                .role("menu")
                .label("Message actions")
                .gap(2.0)
                .padding(4.0)
                .radius(aiden_theme::generated::RADII.popover)
                .fill(p.popover)
                .border(1.0, p.border_field)
                .child(item("Copy", RemoteBotChatAction::Copy { text: body.to_owned() }))
                .child(item("Reply", RemoteBotChatAction::Reply { text: body.to_owned() })),
            p.elevation.popover,
        ));
    }
    line
}

/// A connection the Bot asked for: it is made on the Bot's own computer.
fn remote_connect_card<S: 'static>(
    state: &RemoteBotChatViewState,
    id: &str,
    card: &Value,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let plugin_id = json_str(card, "pluginId").unwrap_or_default();
    let name = plugin_name(&plugin_id);
    let settled = match json_str(card, "status").as_deref() {
        Some("connected") => Some("Connected"),
        Some("dismissed") => Some("Not connected"),
        _ => None,
    };
    let label = if settled.is_some() { name.clone() } else { format!("Connect {name}") };
    let body = col()
        .key(format!("rb-connect-{id}"))
        .role("group")
        .label(label.clone())
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .padding(12.0)
        .radius(aiden_theme::generated::RADII.card)
        .fill(p.popover)
        .border(1.0, p.border_field)
        .child(styled(name, t.small, p.text));
    if let Some(settled) = settled {
        return body.child(styled(settled.to_owned(), t.small, p.text2));
    }
    let connect = button(
        format!("rb-connect-btn-{id}"),
        format!("Finish on {}", state.host_name),
        Variant::Accent,
        Size::Small,
        state.is_busy(RemoteBotOperation::Connect),
        cb.clone(),
        RemoteBotChatAction::Connect { plugin_id },
        p,
        t,
    );
    body.child(styled(json_str(card, "reason").unwrap_or_default(), t.small, p.text2)).child(connect.label(label))
}

fn remote_interrupted_card<S: 'static>(
    state: &RemoteBotChatViewState,
    session: &BotSessionState,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let busy = state.is_busy(RemoteBotOperation::Interrupted);
    let access_changed = session.blocked() == Some("access_changed");
    let mut card = col()
        .key("rb-interrupted-card")
        .role("group")
        .label(format!("{} was interrupted", state.bot_name))
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .padding(12.0)
        .radius(aiden_theme::generated::RADII.card)
        .fill(p.popover)
        .border(1.0, p.border_field)
        .child(styled(BOT_INTERRUPTED_TEXT.to_owned(), t.strong, p.text));
    if access_changed {
        card = card.child(styled(BOT_ACCESS_CHANGED_TEXT.to_owned(), t.small, p.text2));
    }
    let dismiss = button(
        "rb-interrupted-dismiss",
        "Dismiss",
        Variant::Transparent,
        Size::Small,
        busy,
        cb.clone(),
        RemoteBotChatAction::DismissTurn,
        p,
        t,
    );
    let (key, label, disabled, action) = if access_changed {
        ("rb-interrupted-settings", "Open Settings", false, RemoteBotChatAction::ReviewAccess)
    } else {
        ("rb-interrupted-resume", "Resume", busy, RemoteBotChatAction::ResumeTurn)
    };
    let go_on = button(key, label, Variant::Accent, Size::Small, disabled, cb.clone(), action, p, t);
    card.child(row().gap(8.0).child(dismiss).child(go_on))
}

fn remote_handoff_card<S: 'static>(
    state: &RemoteBotChatViewState,
    handoff: &RemoteBotHandoff,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let name = &state.bot_name;
    let taken = state.handoff_taken.contains(&handoff.wait_id);
    let busy = state.is_busy(RemoteBotOperation::Handoff);
    let sign_in = handoff.kind == "sign_in";
    // What only the Bot's own Mac can show: its sign-in, or a step on its own screen.
    let elsewhere = sign_in || handoff.on_bot_screen();
    let page = handoff.open_url.as_deref().and_then(url_host);
    let title = if sign_in {
        let site = handoff.origin.as_deref().and_then(url_host).or_else(|| page.clone());
        let named = handoff.action.strip_prefix("Sign in to ").unwrap_or(&handoff.action);
        format!("Sign in to {} for {name}", site.unwrap_or_else(|| named.to_owned()))
    } else {
        format!("Needs you: {}", handoff.action)
    };
    let press = |key: &'static str, label: &str, variant: Variant, action: RemoteBotChatAction| {
        button(key, label, variant, Size::Small, busy, cb.clone(), action, p, t)
    };
    let answer = |outcome: &str| RemoteBotChatAction::AnswerHandoff { outcome: outcome.to_owned() };
    let mut actions: Vec<El> = Vec::new();
    if elsewhere {
        let variant = if taken { Variant::Transparent } else { Variant::Accent };
        let label = format!("Finish on {}", state.host_name);
        actions.push(press("rb-handoff-finish", &label, variant, RemoteBotChatAction::FinishHandoffOnHost));
    } else {
        let take_label = page.as_ref().map_or("Take control".to_owned(), |host| format!("Take control at {host}"));
        if !taken {
            let take = press("rb-handoff-take", "Take control", Variant::Accent, RemoteBotChatAction::TakeHandoff);
            actions.push(take.label(take_label));
        } else if handoff.open_url.is_some() {
            let again = press(
                "rb-handoff-open-again",
                "Open again",
                Variant::Transparent,
                RemoteBotChatAction::OpenHandoffAgain,
            );
            actions.push(again.label(format!("Open again: {take_label}")));
        }
    }
    if taken {
        actions.push(press("rb-handoff-skip", "Skip", Variant::Transparent, answer("skipped")));
        if !sign_in {
            actions.push(press("rb-handoff-done", "I’m done", Variant::Accent, answer("done")));
        }
    }
    let mut lines: Vec<El> = vec![styled(title, t.strong, p.text)];
    lines.extend(handoff.why.clone().map(|why| styled(why, t.small, p.text2)));
    if let Some(page) = page.filter(|_| !elsewhere) {
        lines.push(styled(format!("Opens {page}"), t.small, p.text3));
    }
    if handoff.on_bot_screen() {
        let place = format!("This step is on {name}’s own screen on {}.", state.host_name);
        lines.push(styled(place, t.small, p.text3));
    }
    if !sign_in && handoff.takes_note {
        let note = format!(
            "{name} reads any note you send. Enter passwords, codes and card numbers on the page, never in the chat."
        );
        lines.push(styled(note, t.small, p.text3));
    }
    lines.push(row().gap(8.0).children(actions));
    col()
        .key("rb-handoff-card")
        .role("group")
        .label(format!("{name} needs you"))
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .padding(12.0)
        .radius(aiden_theme::generated::RADII.card)
        .fill(p.popover)
        .border(1.0, p.border_field)
        .children(lines)
}

fn remote_approval_card<S: 'static>(
    state: &RemoteBotChatViewState,
    approval: &RemoteBotApproval,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let prompt = BotApprovalPrompt {
        bot_id: state.bot_id.clone(),
        wait_id: approval.wait_id.clone(),
        tool_call_id: approval.tool_call_id.clone(),
        tool_name: approval.tool_name.clone(),
        summary: approval.summary.clone(),
        ..BotApprovalPrompt::default()
    };
    let answer = |key: &'static str, label: &str, variant: Variant, decision: &str| {
        let wait_id = approval.wait_id.clone();
        let action = RemoteBotChatAction::AnswerApproval { wait_id, decision: decision.to_owned() };
        button(key, label, variant, Size::Small, false, cb.clone(), action, p, t)
    };
    let mut children: Vec<El> = vec![
        styled(approval_headline(&prompt), t.strong, p.text),
        styled(approval.summary.clone(), t.small, p.text),
        styled(format!("{} is paused until you choose.", state.bot_name), t.small, p.text2),
    ];
    let mut buttons = row().gap(8.0).child(answer("rb-approval-deny", "Deny", Variant::Filled, "deny"));
    if approval.can_allow {
        buttons = buttons.child(answer("rb-approval-allow", "Allow once", Variant::Accent, "allow"));
    } else {
        children.push(el().key("rb-approval-elsewhere").role("note").child(styled(
            format!("Allow it on {}.", state.host_name),
            t.small,
            p.text2,
        )));
    }
    children.push(buttons);
    col()
        .key("rb-approval-card")
        .role("region")
        .label(approval_card_label(&state.bot_name, &prompt))
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .padding(12.0)
        .radius(aiden_theme::generated::RADII.card)
        .fill(p.popover)
        .border(1.0, p.border_field)
        .children(children)
}

fn remote_access_card<S: 'static>(
    state: &RemoteBotChatViewState,
    acc: &BotPendingAccessRequest,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let label = open_access_title(&state.bot_name, acc);
    let busy = state.is_busy(RemoteBotOperation::Access);
    let press = |key: &'static str, label: &str, variant: Variant, action: RemoteBotChatAction| {
        button(key, label, variant, Size::Small, busy, cb.clone(), action, p, t)
    };
    let answer = |choice: &str| RemoteBotChatAction::AnswerAccess { choice: choice.to_owned() };
    let offers = |choice: &str| acc.choices.iter().any(|offered| offered == choice);
    let mut children = vec![styled(label.clone(), t.strong, p.text)];
    if acc.target == "folder" {
        children.extend(acc.place.clone().map(|place| styled(place, t.small, p.text3)));
    }
    children.push(styled(acc.why.clone(), t.small, p.text2));
    if let Some(count) = acc.approval_count.filter(|_| acc.target == "folder") {
        let line = format!("You’ve allowed this folder {count} times in the last 2 weeks.");
        children.push(styled(line, t.small, p.text3));
    }
    let mut buttons = row().gap(8.0).child(press("rb-access-deny", "Deny", Variant::Filled, answer("not_now")));
    if offers("once") {
        buttons = buttons.child(press("rb-access-once", "Allow once", Variant::Accent, answer("once")));
    }
    if offers("always") {
        let more =
            press("rb-access-more", "More ways to allow", Variant::Accent, RemoteBotChatAction::ToggleAccessMenu);
        buttons = buttons.child(more);
        if state.access_menu_open {
            let cb_always = cb.clone();
            let always = answer("always");
            let hint =
                format!("{} can use this folder from now on. Remove it in Settings → Approvals.", state.bot_name);
            let item = col()
                .key("rb-access-always")
                .role("menuitem")
                .label("Always for this folder")
                .gap(2.0)
                .px(8.0)
                .py(6.0)
                .radius(aiden_theme::generated::RADII.control)
                .hover_fill(p.list_hover)
                .focusable(true)
                .on_press(move |s: &mut S| cb_always(s, always.clone()))
                .child(styled("Always for this folder".to_owned(), t.small, p.text))
                .child(styled(hint, t.small, p.text3).w_full().min_w(0.0).wrap());
            buttons = buttons.child(crate::with_shadows(
                col()
                    .key("rb-access-menu")
                    .role("menu")
                    .padding(4.0)
                    .radius(aiden_theme::generated::RADII.popover)
                    .fill(p.popover)
                    .border(1.0, p.border_field)
                    .anchored("rb-access-more".to_owned(), Side::Bottom, Align::End, 4.0)
                    .raise()
                    .child(item),
                p.elevation.popover,
            ));
        }
    }
    children.push(buttons);
    col()
        .key("rb-access-card")
        .role("group")
        .label(label)
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .padding(12.0)
        .radius(aiden_theme::generated::RADII.card)
        .fill(p.popover)
        .border(1.0, p.border_field)
        .children(children)
}

/// The plan's steps and, one row per action, what it covers.
fn remote_plan_review(plan: &BotPlanView, active: bool, p: &Pal, t: &Type) -> [El; 2] {
    let mut steps = col().key("rb-plan-steps").role("list").label("Plan steps").w_full().min_w(0.0).gap(2.0);
    for step in &plan.steps {
        let mut line = row().role("listitem").w_full().min_w(0.0).gap(4.0);
        if active {
            let mark = match step.status.as_str() {
                "done" => "Done",
                "skipped" => "Skipped",
                _ => "Pending",
            };
            line = line.child(styled(mark.to_owned(), t.small, p.text3).shrink());
        }
        steps = steps.child(line.child(styled(step.text.clone(), t.small, p.text).min_w(0.0).grow(1.0).wrap()));
    }
    let mut coverage = col().key("rb-plan-items").role("list").label("Plan coverage").w_full().min_w(0.0).gap(2.0);
    for (_, item) in &plan.items {
        let line = match (item.used, item.max) {
            (Some(used), Some(max)) if active => format!("{} · {used} of {max} used", item.line),
            _ => item.line.clone(),
        };
        coverage = coverage.child(
            el().role("listitem").w_full().min_w(0.0).child(styled(line, t.small, p.text).w_full().min_w(0.0).wrap()),
        );
    }
    [steps, coverage]
}

fn remote_plan_error(state: &RemoteBotChatViewState, plan: &BotPlanView, p: &Pal, t: &Type) -> Option<El> {
    let error = state.plan_errors.get(&plan.plan_id)?;
    let line = styled(error.clone(), t.small, p.status(Tone::Red).ink);
    Some(el().key("rb-plan-error").role("alert").child(line))
}

fn remote_plan_card<S: 'static>(
    state: &RemoteBotChatViewState,
    plan: &BotPlanView,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let eyebrow = match &plan.from {
        Some(from) => format!("{from} asked {} to do this", state.bot_name),
        None => format!("{} has a plan", state.bot_name),
    };
    let busy = state.plan_busy(&plan.plan_id);
    let answer = |key: &'static str, label: &str, variant: Variant, decision: &str| {
        let action = RemoteBotChatAction::AnswerPlan { decision: decision.to_owned() };
        button(key, label, variant, Size::Small, busy, cb.clone(), action, p, t)
    };
    let mut children = vec![
        styled(eyebrow.clone(), t.small, p.text3),
        styled("Approve this plan?".to_owned(), t.strong, p.text),
        styled(plan.title.clone(), t.small, p.text),
        styled(plan.why.clone(), t.small, p.text2),
    ];
    children.extend(remote_plan_review(plan, false, p, t));
    children.extend(remote_plan_error(state, plan, p, t));
    let deny = answer("rb-plan-deny", "Deny", Variant::Filled, "not_now");
    let allow = answer("rb-plan-approve", "Allow once", Variant::Accent, "approve");
    children.push(row().gap(8.0).child(deny).child(allow));
    remote_plan_box("rb-plan-card", eyebrow, children, p)
}

fn remote_plan_box(key: &'static str, label: String, children: Vec<El>, p: &Pal) -> El {
    col()
        .key(key)
        .role("group")
        .label(label)
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .padding(12.0)
        .radius(aiden_theme::generated::RADII.card)
        .fill(p.popover)
        .border(1.0, p.border_field)
        .children(children)
}

/// A plan the person approved, or one that ended.
fn remote_active_plan<S: 'static>(
    state: &RemoteBotChatViewState,
    plan: &BotPlanView,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    if plan.status != "active" {
        let (done, total) = plan_progress(plan);
        return styled(format!("Plan ended · {done} of {total} steps"), t.small, p.text3).key("rb-plan-ended");
    }
    let eyebrow = plan.expires_at.map_or("Approved".to_owned(), |at| {
        format!("Approved · ends in {} min", ((at - state.now_ms).max(0) + 59_999) / 60_000)
    });
    let mut children = vec![
        styled(eyebrow, t.small, p.text3),
        styled(plan.title.clone(), t.strong, p.text),
        styled(plan.why.clone(), t.small, p.text2),
    ];
    children.extend(remote_plan_review(plan, true, p, t));
    children.extend(remote_plan_error(state, plan, p, t));
    let busy = state.plan_busy(&plan.plan_id);
    let stop = RemoteBotChatAction::AnswerPlan { decision: "stop".to_owned() };
    children.push(button("rb-plan-stop", "Stop plan", Variant::Filled, Size::Small, busy, cb.clone(), stop, p, t));
    remote_plan_box("rb-active-plan", format!("{}’s approved plan", state.bot_name), children, p)
}
