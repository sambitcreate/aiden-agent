//! Remote Bot chat view (`renderer/main/remote-bot-chat-view.tsx`).
//!
//! Renders a paired Mac / server Bot's durable conversation: live session following, idempotent
//! sends and optimistic echoes, the one Needs-you slot (hand-off, approval, access, plan,
//! question), routine and memory cards, shared image reads, queued withdrawal, seen tracking and
//! Load older pagination.

use std::collections::{HashMap, HashSet};

use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use rune::{El, Key, KeyEvent, TextEdit, Tx, col, edit_access, el, row, text_input};
use serde_json::Value;

use crate::chat_pane::{BotPendingQuestion, bot_reply_quote, json_str};
use crate::chat_pause::BotSessionState;
use crate::remote_bot_session::{
    BotPendingAccessRequest, BotPlanView, RemoteBotApproval, RemoteBotHandoff, RemoteBotLiveSnapshot,
    RemoteBotSessionEntriesPage, RemoteBotSessionEvent, RemoteBotSessionView, RemoteBotSessionWire,
    host_serves_bot_handoffs, host_shares_bot_sessions, remote_bot_access_request, remote_bot_plan_view,
    remote_bot_session_gap_description, remote_bot_session_view, with_older_remote_bot_entries,
};
use crate::transcript_rows::{BotChatActivityLevel, BotQueuedMessage, BotTranscriptRowOptions, bot_transcript_rows};
use crate::turns::BotTranscriptEntry;

/// Maximum inline image bytes (`MAX_INLINE_IMAGE_BYTES`).
pub const MAX_INLINE_IMAGE_BYTES: usize = 8 * 1024 * 1024;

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
    pub request_id: String,
    pub text: String,
    pub seen: HashSet<String>,
    pub at: i64,
    pub queued: bool,
    pub accepted: bool,
}

/// A send whose acknowledgement was lost, kept so the same draft replays its exact body and key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsettledRemoteSend {
    pub text: String,
    pub photos: String,
    pub key: String,
    pub body: Value,
}

/// A routine/skill/other proposal answer settled locally before the host frame arrives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposalReceipt {
    pub status: String,
    pub routine_id: Option<String>,
}

/// Actions emitted by the Rune view and handled by [`RemoteBotChatViewState::handle_action`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteBotChatAction {
    Send,
    Queue,
    Steer,
    Stop,
    RetryFailed { failed_id: String, text: String },
    AnswerApproval { wait_id: String, decision: String },
    AnswerHandoff { wait_id: String, outcome: String, note: Option<String> },
    TakeHandoff { wait_id: String, url: Option<String> },
    FinishHandoffOnHost { wait_id: String },
    AnswerAccess { wait_id: String, choice: String },
    AnswerPlan { plan_id: String, decision: String },
    AnswerQuestion,
    SelectQuestionOption { label: String },
    ToggleQuestionCustom,
    SubmitQuestion,
    LoadOlder,
    Reload,
    Pause,
    Resume,
    RemoveQueued { submission_id: String },
    RespondProposal { proposal_id: String, decision: String },
    MessageMenuToggle { id: Option<String> },
    Copy { text: String },
    Reply { text: String },
    NeedsYouNext,
    NeedsYouPrevious,
    ChooseQuestionOption { label: String },
    ToggleMoreMenu,
    ApprovalShortcutAllow,
    ApprovalShortcutDeny,
}

/// An IPC call the host must make on the remote view's behalf.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteBotChatEffect {
    Subscribe { host_id: String, bot_id: String },
    Unsubscribe,
    BotSend { host_id: String, resource_id: String, idempotency_key: String, body: Value },
    RespondApproval { host_id: String, resource_id: String, idempotency_key: String, body: Value },
    AnswerQuestion { host_id: String, resource_id: String, item_id: String, idempotency_key: String, body: Value },
    AnswerHandoff { host_id: String, resource_id: String, item_id: String, idempotency_key: String, body: Value },
    HandoffOpenOnMac { host_id: String, resource_id: String, item_id: String, idempotency_key: String },
    OpenExternal { url: String },
    AnswerAccess { host_id: String, resource_id: String, item_id: String, idempotency_key: String, body: Value },
    RespondPlan { host_id: String, resource_id: String, item_id: String, idempotency_key: String, body: Value },
    WithdrawQueued { host_id: String, resource_id: String, item_id: String, idempotency_key: String, body: Value },
    RespondProposal { host_id: String, resource_id: String, item_id: String, idempotency_key: String, body: Value },
    LoadOlder { host_id: String, bot_id: String, before: Option<String> },
    ReloadSession { host_id: String, bot_id: String },
    BotPause { host_id: String, resource_id: String, idempotency_key: String },
    BotUnpause { host_id: String, resource_id: String, idempotency_key: String },
    BotStop { host_id: String, resource_id: String, idempotency_key: String },
    LoadImage { host_id: String, resource_id: String, item_id: String },
    CopyText { text: String },
    MarkSeen { key: String, reply_at: Option<i64> },
    SetToggle { value: bool },
}

/// The state backing `RemoteBotChatView`.
#[derive(Debug, Clone)]
pub struct RemoteBotChatViewState {
    pub host_id: String,
    pub host_name: String,
    pub bot_id: String,
    pub bot_name: String,
    pub host_features: Vec<String>,
    pub host_capabilities: Vec<String>,
    pub host_unpaired: bool,
    pub feed_last_reply_at: Option<i64>,
    pub row_session_state: Option<String>,
    pub session: Option<RemoteBotSessionView>,
    pub gone: bool,
    pub failed: Option<String>,
    pub stream: String,
    pub draft: String,
    pub attached_photos: usize,
    pub attachment_names: Vec<String>,
    pub pending_send_key: Option<String>,
    pub pending_handoff_key: Option<String>,
    pub handoff_in_flight: bool,
    pub handoff_answer_in_flight: HashMap<String, String>,
    pub handoff_taken: HashSet<String>,
    pub handoff_unsettled: Option<(String, String, Option<String>, String)>,
    pub pending_sends: Vec<RemotePendingSend>,
    pub unsettled_send: Option<UnsettledRemoteSend>,
    pub key_seq: u64,
    pub answering_question: bool,
    pub settled_question: Option<(String, u64)>,
    pub settled_approval: Option<(String, u64)>,
    pub settled_access: Option<String>,
    pub settled_plan: Option<String>,
    pub settled_handoff: Option<(String, u64)>,
    pub question_generation: u64,
    pub approval_generation: u64,
    pub handoff_generation: u64,
    pub removed_queued: HashSet<String>,
    pub loading_older: bool,
    pub older_on_host_only: bool,
    pub proposal_receipts: HashMap<String, ProposalReceipt>,
    pub proposal_busy: Option<String>,
    pub plan_errors: HashMap<String, String>,
    pub access_busy: Option<String>,
    pub toasts: Vec<(String, String)>,
    pub seen: RemoteBotSeen,
    pub shown_reply_at: Option<i64>,
    pub seen_key: String,
    pub images_loaded: HashMap<String, String>,
    pub images_gone: HashSet<String>,
    pub image_requests: HashSet<String>,
    pub message_menu: Option<String>,
    pub needs_you_choice: Option<String>,
    pub question_choice: Option<String>,
    pub question_custom_open: bool,
    pub question_custom: String,
    pub question_answering: bool,
    pub approving_wait: Option<String>,
    pub now_ms: i64,
    pub viewport_height: f32,
    pub viewport_top: f32,
    pub scroll_follow: bool,
    pub approval_status: Option<String>,
    pub error: Option<String>,
    pub last_snapshot_entries_len: usize,
    pub more_menu_open: bool,
}

impl Default for RemoteBotChatViewState {
    fn default() -> Self {
        Self {
            host_id: String::new(),
            host_name: "Studio".to_owned(),
            bot_id: String::new(),
            bot_name: "Planner".to_owned(),
            host_features: Vec::new(),
            host_capabilities: Vec::new(),
            host_unpaired: false,
            feed_last_reply_at: None,
            row_session_state: None,
            session: None,
            gone: false,
            failed: None,
            stream: "streaming".to_owned(),
            draft: String::new(),
            attached_photos: 0,
            attachment_names: Vec::new(),
            pending_send_key: None,
            pending_handoff_key: None,
            handoff_in_flight: false,
            handoff_answer_in_flight: HashMap::new(),
            handoff_taken: HashSet::new(),
            handoff_unsettled: None,
            pending_sends: Vec::new(),
            unsettled_send: None,
            key_seq: 0,
            answering_question: false,
            settled_question: None,
            settled_approval: None,
            settled_access: None,
            settled_plan: None,
            settled_handoff: None,
            question_generation: 0,
            approval_generation: 0,
            handoff_generation: 0,
            removed_queued: HashSet::new(),
            loading_older: false,
            older_on_host_only: false,
            proposal_receipts: HashMap::new(),
            proposal_busy: None,
            plan_errors: HashMap::new(),
            access_busy: None,
            toasts: Vec::new(),
            seen: RemoteBotSeen::default(),
            shown_reply_at: None,
            seen_key: String::new(),
            images_loaded: HashMap::new(),
            images_gone: HashSet::new(),
            image_requests: HashSet::new(),
            message_menu: None,
            needs_you_choice: None,
            question_choice: None,
            question_custom_open: false,
            question_custom: String::new(),
            question_answering: false,
            approving_wait: None,
            now_ms: 0,
            viewport_height: 0.0,
            viewport_top: 0.0,
            scroll_follow: true,
            approval_status: None,
            error: None,
            last_snapshot_entries_len: 0,
            more_menu_open: false,
        }
    }
}

impl RemoteBotChatViewState {
    pub fn next_key(&mut self, prefix: &str) -> String {
        self.key_seq += 1;
        let mut x = self.key_seq.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0x517C_C1B7_2722_0A95;
        x ^= x >> 30;
        x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
        x ^= x >> 27;
        format!("{prefix}-{x:016x}{:08x}", self.key_seq as u32)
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

    pub fn has_activity_capability(&self) -> bool {
        self.host_capabilities.iter().any(|c| c == "bot:activity")
            && self.host_features.iter().any(|f| f == "bot-activity-v1")
    }

    pub fn has_photos(&self) -> bool {
        self.host_features.iter().any(|f| f == "bot-attachments-v1")
    }

    pub fn has_connections(&self) -> bool {
        self.host_features.iter().any(|f| f == "bot-connection-requests-v1")
    }

    pub fn has_images(&self) -> bool {
        self.host_capabilities.iter().any(|c| c == "bot:images")
    }

    pub fn offers_queue(&self) -> bool {
        self.has_activity_capability()
    }

    pub fn paused(&self) -> bool {
        self.session.as_ref().is_some_and(|v| v.paused)
    }

    pub fn snapshot(&self) -> Option<&RemoteBotLiveSnapshot> {
        self.session.as_ref().map(|v| &v.snapshot)
    }

    pub fn snapshot_state_kind(&self) -> Option<&'static str> {
        if self.gone || self.session.is_none() {
            return None;
        }
        let state = self.session.as_ref().map(|v| v.snapshot.state.clone()).unwrap_or_default();
        Some(state.kind())
    }

    pub fn composer_blocked(&self) -> bool {
        let Some(sess) = &self.session else { return true };
        if sess.paused || self.handoff_in_flight {
            return true;
        }
        if let Some(h) = &sess.handoff
            && (h.kind == "sign_in" || !h.takes_note)
        {
            return true;
        }
        if let Some(plan) = &sess.snapshot.plan
            && plan.status == "pending"
        {
            return true;
        }
        if sess.snapshot.question.is_some() && !self.question_on_show() {
            return true;
        }
        if self.host_unpaired {
            return true;
        }
        false
    }

    pub fn handoff(&self) -> Option<&RemoteBotHandoff> {
        self.session.as_ref().and_then(|v| v.handoff.as_ref()).filter(|h| {
            let hidden =
                self.settled_handoff.as_ref().is_some_and(|(w, g)| w == &h.wait_id && *g == self.handoff_generation);
            !hidden
        })
    }

    pub fn approval(&self) -> Option<&RemoteBotApproval> {
        self.session.as_ref().and_then(|v| v.approval.as_ref()).filter(|a| {
            let hidden =
                self.settled_approval.as_ref().is_some_and(|(w, g)| w == &a.wait_id && *g == self.approval_generation);
            !hidden
        })
    }

    pub fn question_data(&self) -> Option<BotPendingQuestion> {
        let raw = self.snapshot()?.question.as_ref()?;
        let parsed: BotPendingQuestion = serde_json::from_value(raw.clone()).ok()?;
        let hidden =
            self.settled_question.as_ref().is_some_and(|(w, g)| w == &parsed.wait_id && *g == self.question_generation);
        if hidden { None } else { Some(parsed) }
    }

    pub fn access_request(&self) -> Option<&BotPendingAccessRequest> {
        let req = self.snapshot()?.access_request.as_ref()?;
        let hidden = self.settled_access.as_deref() == Some(req.wait_id.as_str());
        if hidden { None } else { Some(req) }
    }

    pub fn plan(&self) -> Option<&BotPlanView> {
        let plan = self.snapshot()?.plan.as_ref()?;
        let hidden = plan.status == "pending" && self.settled_plan.as_deref() == Some(plan.plan_id.as_str());
        if hidden { None } else { Some(plan) }
    }

    pub fn pending_plan(&self) -> Option<&BotPlanView> {
        self.plan().filter(|p| p.status == "pending")
    }

    pub fn active_plan(&self) -> Option<&BotPlanView> {
        self.plan().filter(|p| p.status == "active")
    }

    pub fn slot_keys(&self) -> Vec<(String, u8)> {
        let mut items: Vec<(String, u8)> = Vec::new();
        if let Some(h) = self.handoff() {
            items.push((format!("handoff:{}", h.wait_id), 0));
        }
        if let Some(a) = self.approval() {
            items.push((format!("approval:{}", a.wait_id), 1));
        }
        if let Some(acc) = self.access_request() {
            items.push((format!("access:{}", acc.wait_id), 2));
        }
        if let Some(plan) = self.pending_plan() {
            items.push((format!("plan:{}:{}", plan.plan_id, plan.revision), 3));
        }
        if let Some(q) = self.question_data() {
            items.push((format!("question:{}", q.wait_id), 6));
        }
        items.sort_by_key(|(_, order)| *order);
        items
    }

    pub fn current_slot_key(&self) -> Option<String> {
        let ordered = self.slot_keys();
        let index = self
            .needs_you_choice
            .as_ref()
            .and_then(|chosen| ordered.iter().position(|(key, _)| key == chosen))
            .unwrap_or(0);
        ordered.get(index).map(|(key, _)| key.clone())
    }

    pub fn slot_position(&self) -> Option<(usize, usize)> {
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

    pub fn question_on_show(&self) -> bool {
        self.current_slot_key().is_some_and(|k| k.starts_with("question:"))
    }

    pub fn composer_readiness_message(&self) -> Option<String> {
        if let Some(_plan) = self.pending_plan() {
            let shown = self.current_slot_key().is_some_and(|k| k.starts_with("plan:"));
            return Some(if shown {
                "Answer the plan above, then send a message.".to_owned()
            } else {
                "Answer the plan under Needs you, then send a message.".to_owned()
            });
        }
        if self.question_data().is_some() && !self.question_on_show() {
            let count = self.slot_keys().len();
            return Some(format!("Answer {}’s question first. It’s {count} of {count} above.", self.bot_name));
        }
        if self.paused() {
            return Some(format!("{} is paused.", self.bot_name));
        }
        if let Some(h) = self.handoff() {
            if h.kind == "sign_in" {
                return Some(format!("Finish signing in on {}, or skip it.", self.host_name));
            }
            if !h.takes_note {
                return Some(format!(
                    "This card takes no note, so a password or code never reaches {}.",
                    self.bot_name
                ));
            }
        }
        let state = self.snapshot_state_kind();
        if state == Some("unavailable") {
            if self.row_session_state.as_deref() == Some("paused") {
                return Some(format!(
                    "{} is paused on {}. Resume it there to send messages.",
                    self.bot_name, self.host_name
                ));
            }
            return Some(format!("{} can’t take messages on {} right now.", self.bot_name, self.host_name));
        }
        None
    }

    pub fn composer_placeholder(&self) -> String {
        if !self.composer_blocked() {
            return if self.handoff().is_some() {
                "Add a note and send to mark it done".to_owned()
            } else {
                format!("Message {}", self.bot_name)
            };
        }
        match self.composer_readiness_message() {
            Some(msg) if msg.trim_end().ends_with('…') => "One moment…".to_owned(),
            Some(_) => "Can’t send yet".to_owned(),
            None => "Choose a chat model to start".to_owned(),
        }
    }

    // ---- Host interactions ----------------------------------------------------------------

    pub fn on_snapshot(&mut self, wire: RemoteBotSessionWire) {
        self.gone = false;
        self.failed = None;
        let view = remote_bot_session_view(&wire);
        self.apply_view(view);
    }

    pub fn apply_view(&mut self, view: RemoteBotSessionView) {
        let snapshot = view.snapshot.clone();
        self.session = Some(view);
        self.stream = "streaming".to_owned();
        self.loading_older = false;
        self.settle_pending_sends(&snapshot);
        self.sync_question_generation(&snapshot);
        self.mark_seen_from_shown();
        self.request_missing_images(&snapshot);
    }

    fn sync_question_generation(&mut self, snapshot: &RemoteBotLiveSnapshot) {
        // New question/approval object instances count as a fresh ask (resume asks again).
        if snapshot.question.is_some() {
            self.question_generation += 1;
        }
        if snapshot.access_request.is_some() && self.settled_access.is_some() {
            let same = snapshot.access_request.as_ref().is_some_and(|a| Some(a.wait_id.clone()) == self.settled_access);
            if !same {
                self.settled_access = None;
            }
        }
        if snapshot.plan.is_some() && self.settled_plan.is_some() {
            let same = snapshot.plan.as_ref().is_some_and(|p| Some(p.plan_id.clone()) == self.settled_plan);
            if !same {
                self.settled_plan = None;
            }
        }
    }

    pub fn on_event(&mut self, event: &RemoteBotSessionEvent) -> bool {
        let Some(view) = self.session.clone() else { return false };
        match crate::remote_bot_session::apply_remote_bot_session_event(&view, event) {
            Some(next) => {
                if matches!(event.kind, crate::remote_bot_session::RemoteBotEventKind::Snapshot(_)) {
                    self.apply_view(next);
                    return false;
                }
                let prev_q = view.snapshot.question.clone();
                let next_q = next.snapshot.question.clone();
                if next_q.is_some() && next_q != prev_q {
                    self.question_generation += 1;
                }
                let prev_h = view.handoff.clone();
                let next_h = next.handoff.clone();
                if next_h.is_some() && next_h != prev_h {
                    self.handoff_generation += 1;
                }
                let prev_ap = view.approval.clone();
                let next_ap = next.approval.clone();
                if next_ap.is_some() && next_ap != prev_ap {
                    self.approval_generation += 1;
                }
                let snapshot = next.snapshot.clone();
                self.session = Some(next);
                self.settle_pending_sends(&snapshot);
                if next_q.is_none() {
                    self.question_choice = None;
                    self.question_custom_open = false;
                    self.question_answering = false;
                }
                self.mark_seen_from_shown();
                self.request_missing_images(&snapshot);
                false
            }
            None => true,
        }
    }

    pub fn on_question_event(&mut self, question: Option<Value>) {
        if let Some(session) = &mut self.session {
            session.snapshot.question = question;
        }
        if self.session.as_ref().is_some_and(|s| s.snapshot.question.is_some()) {
            self.question_generation += 1;
        } else {
            self.question_choice = None;
            self.question_custom_open = false;
            self.question_answering = false;
        }
    }

    pub fn on_approval_event(&mut self, approval: Option<RemoteBotApproval>) {
        if let Some(session) = &mut self.session {
            session.approval = approval;
        }
        if self.session.as_ref().is_some_and(|s| s.approval.is_some()) {
            self.approval_generation += 1;
        }
    }

    pub fn on_handoff_event(&mut self, handoff: Option<RemoteBotHandoff>) {
        if let Some(session) = &mut self.session {
            session.handoff = handoff;
        }
        if self.session.as_ref().is_some_and(|s| s.handoff.is_some()) {
            self.handoff_generation += 1;
        }
    }

    pub fn on_access_event(&mut self, access: Option<crate::remote_bot_session::RemoteBotAccessRequest>) {
        if let Some(session) = &mut self.session {
            session.snapshot.access_request =
                access.as_ref().map(|r| remote_bot_access_request(&session.snapshot.bot_id, r));
        }
        if self.session.as_ref().and_then(|s| s.snapshot.access_request.as_ref()).is_some() {
            let wait =
                self.session.as_ref().and_then(|s| s.snapshot.access_request.as_ref()).map(|a| a.wait_id.clone());
            if wait != self.settled_access {
                self.settled_access = None;
            }
        }
    }

    pub fn on_plan_event(&mut self, plan: Option<crate::remote_bot_session::RemoteBotPlan>) {
        if let Some(session) = &mut self.session {
            session.snapshot.plan = plan.as_ref().map(|p| remote_bot_plan_view(&session.snapshot.bot_id, p));
        }
        if let Some(session) = &self.session {
            if let Some(plan) = &session.snapshot.plan
                && plan.status == "pending"
                && self.settled_plan.as_deref() == Some(plan.plan_id.as_str())
            {
                self.settled_plan = None;
            }
            if session.snapshot.plan.is_none() {
                self.settled_plan = None;
            }
        }
    }

    pub fn on_paused_event(&mut self, paused: bool, state: &str) {
        if let Some(session) = &mut self.session {
            session.paused = paused;
            session.snapshot.state = match state {
                "running" => BotSessionState::Running { submission_id: "remote".to_owned() },
                "interrupted" => BotSessionState::Interrupted { submission_id: "remote".to_owned(), blocked: None },
                "unavailable" => BotSessionState::Unavailable,
                _ => BotSessionState::Idle,
            };
        }
    }

    fn settle_pending_sends(&mut self, snapshot: &RemoteBotLiveSnapshot) {
        if self.pending_sends.is_empty() {
            return;
        }
        let mut arrivals: Vec<(String, String)> = Vec::new();
        for entry in &snapshot.entries {
            if let BotTranscriptEntry::User { id, text, .. } = entry {
                arrivals.push((id.clone(), text.clone()));
            }
        }
        for q in &snapshot.queued {
            arrivals.push((format!("queued:{}", q.submission_id), q.text.clone()));
        }
        let mut taken: HashSet<String> = HashSet::new();
        let mut drop = HashSet::new();
        for send in &self.pending_sends {
            if let Some((id, _)) =
                arrivals.iter().find(|(id, text)| !taken.contains(id) && !send.seen.contains(id) && *text == send.text)
            {
                taken.insert(id.clone());
                drop.insert(send.request_id.clone());
            }
        }
        if !drop.is_empty() {
            self.pending_sends.retain(|s| !drop.contains(&s.request_id));
        }
    }

    fn mark_seen_from_shown(&mut self) {
        let Some(entries) = self.snapshot().map(|s| s.entries.clone()) else { return };
        if entries.is_empty() {
            return;
        }
        if self.seen_key.is_empty() {
            self.seen_key = format!("{}/{}", self.host_id, self.bot_id);
        }
        let shown = remote_bot_shown_reply_at(&entries, self.feed_last_reply_at);
        if shown != self.shown_reply_at {
            self.shown_reply_at = shown;
            if let Some(at) = shown {
                self.seen = self.seen.with_seen(&self.seen_key, Some(at));
            }
        }
    }

    fn remote_image_readable(mime: &str, size: usize) -> bool {
        (mime == "image/png" || mime == "image/jpeg") && size > 0 && size <= MAX_INLINE_IMAGE_BYTES
    }

    fn request_missing_images(&mut self, snapshot: &RemoteBotLiveSnapshot) {
        if !self.has_images() || self.stream != "streaming" {
            return;
        }
        for entry in &snapshot.entries {
            if let BotTranscriptEntry::SharedImage { id, mime_type, size, data, .. } = entry
                && data.is_empty()
                && Self::remote_image_readable(mime_type, *size)
                && !self.images_loaded.contains_key(id)
                && !self.images_gone.contains(id)
                && !self.image_requests.contains(id)
            {
                self.image_requests.insert(id.clone());
            }
        }
    }

    /// Effects needed right after mount/open (`subscribe`, image reads, mark seen).
    pub fn begin(&mut self) -> Vec<RemoteBotChatEffect> {
        let mut effects = Vec::new();
        if self.host_unpaired || !self.shares_sessions() {
            return effects;
        }
        self.stream = "streaming".to_owned();
        self.failed = None;
        self.gone = false;
        effects.push(RemoteBotChatEffect::Subscribe { host_id: self.host_id.clone(), bot_id: self.bot_id.clone() });
        self.seen_key = format!("{}/{}", self.host_id, self.bot_id);
        self.mark_seen_from_shown();
        if let Some(at) = self.shown_reply_at {
            effects.push(RemoteBotChatEffect::MarkSeen { key: self.seen_key.clone(), reply_at: Some(at) });
        }
        for id in self.image_requests.clone() {
            effects.push(RemoteBotChatEffect::LoadImage {
                host_id: self.host_id.clone(),
                resource_id: self.bot_id.clone(),
                item_id: id,
            });
        }
        effects
    }

    pub fn on_image_result(&mut self, item_id: &str, result: Result<(String, Vec<u8>), String>) {
        self.image_requests.remove(item_id);
        match result {
            Ok((mime, bytes)) => {
                // Keep the exact bytes for the view; base64 data URL for parity consumers.
                self.images_loaded.insert(item_id.to_owned(), encode_data_url(&mime, &bytes));
            }
            Err(_) => {
                self.images_gone.insert(item_id.to_owned());
            }
        }
    }

    /// Effective entries with shared images filled or replaced by the text fallback (`withRemoteBotImages`).
    pub fn displayed_entries(&self) -> Vec<BotTranscriptEntry> {
        let Some(snapshot) = self.snapshot() else { return Vec::new() };
        snapshot
            .entries
            .iter()
            .map(|entry| match entry {
                BotTranscriptEntry::SharedImage { id, name, mime_type, size, data, at } => {
                    if !data.is_empty() {
                        return entry.clone();
                    }
                    if let Some(url) = self.images_loaded.get(id) {
                        return BotTranscriptEntry::SharedImage {
                            id: id.clone(),
                            name: name.clone(),
                            mime_type: mime_type.clone(),
                            size: *size,
                            data: url.clone(),
                            at: *at,
                        };
                    }
                    if self.images_gone.contains(id) || !Self::remote_image_readable(mime_type, *size) {
                        return BotTranscriptEntry::Assistant {
                            id: id.clone(),
                            text: format!("I shared an image: {name}. Open this chat on its computer to see it."),
                            tool_calls: Vec::new(),
                            stop_reason: Some("stop".to_owned()),
                            at: *at,
                        };
                    }
                    entry.clone()
                }
                other => other.clone(),
            })
            .collect()
    }

    pub fn transcript_rows(&self) -> Vec<crate::transcript_rows::BotTranscriptRow> {
        let Some(snapshot) = self.snapshot() else { return Vec::new() };
        let entries = self.displayed_entries();
        let queued: Vec<BotQueuedMessage> = snapshot.queued.clone();
        let running = snapshot.state.is_running();
        bot_transcript_rows(
            &entries,
            snapshot.partial.as_deref(),
            &BotTranscriptRowOptions { running, level: BotChatActivityLevel::Detailed, queued },
        )
    }

    // ---- Sends ----------------------------------------------------------------------------

    pub fn send(&mut self, when_busy: Option<&str>) -> Result<Option<RemoteBotChatEffect>, String> {
        if self.composer_blocked() && self.handoff().is_none() {
            return Ok(None);
        }
        if let Some(handoff) = self.handoff().cloned() {
            let draft = self.draft.clone();
            return self.send_handoff_note(&handoff, &draft);
        }
        if self.draft.trim().is_empty() && self.attached_photos == 0 {
            return Err("Empty message.".to_owned());
        }
        let full_text = self.draft.clone();
        let identity = format!("photos:{}:{}", self.attached_photos, self.attachment_names.join("|"));
        let retry = self.unsettled_send.as_ref().filter(|u| u.text == full_text && u.photos == identity).cloned();
        self.unsettled_send = None;
        let running = self.snapshot().is_some_and(|s| s.state.is_running());
        let (key, body) = if let Some(retry) = retry {
            (retry.key, retry.body)
        } else {
            let key = self.next_key("key");
            let mut body = serde_json::json!({ "text": full_text });
            if let Some(when) = when_busy
                && self.offers_queue()
            {
                body["whenBusy"] = Value::String(if when == "steer" { "steer".to_owned() } else { "queue".to_owned() });
            }
            (key, body)
        };
        let seen: HashSet<String> = self
            .snapshot()
            .map(|s| {
                let mut ids = HashSet::new();
                for entry in &s.entries {
                    if let BotTranscriptEntry::User { id, .. } = entry {
                        ids.insert(id.clone());
                    }
                }
                for q in &s.queued {
                    ids.insert(format!("queued:{}", q.submission_id));
                }
                ids
            })
            .unwrap_or_default();
        let echo = RemotePendingSend {
            request_id: key.clone(),
            text: full_text.clone(),
            seen,
            at: self.now_ms,
            queued: running && when_busy == Some("queue") && self.offers_queue(),
            accepted: false,
        };
        self.pending_sends.push(echo);
        self.draft.clear();
        self.clear_attachments();
        self.error = None;
        Ok(Some(RemoteBotChatEffect::BotSend {
            host_id: self.host_id.clone(),
            resource_id: self.bot_id.clone(),
            idempotency_key: key,
            body,
        }))
    }

    pub fn on_send_ack(&mut self, key: &str) {
        for echo in &mut self.pending_sends {
            if echo.request_id == key {
                echo.accepted = true;
            }
        }
    }

    pub fn on_send_failed(&mut self, key: &str, code: Option<&str>, message: &str) {
        let echo = self.pending_sends.iter().find(|e| e.request_id == key).cloned();
        self.pending_sends.retain(|e| e.request_id != key);
        if let Some(echo) = &echo {
            self.draft = echo.text.clone();
        }
        if code == Some("outcome_unknown") {
            let text = echo.as_ref().map(|e| e.text.clone()).unwrap_or_default();
            self.unsettled_send = Some(UnsettledRemoteSend {
                text: text.clone(),
                photos: format!("photos:{}:{}", self.attached_photos, self.attachment_names.join("|")),
                key: key.to_owned(),
                body: serde_json::json!({ "text": text }),
            });
        }
        self.error = Some(message.to_owned());
        self.toasts.push(("error".to_owned(), message.to_owned()));
    }

    pub fn retry_failed(&mut self, text: &str) -> Option<RemoteBotChatEffect> {
        let key = self.next_key("key");
        let running = self.snapshot().is_some_and(|s| s.state.is_running());
        let seen: HashSet<String> = self
            .snapshot()
            .map(|s| {
                let mut ids = HashSet::new();
                for entry in &s.entries {
                    if let BotTranscriptEntry::User { id, .. } = entry {
                        ids.insert(id.clone());
                    }
                }
                ids
            })
            .unwrap_or_default();
        self.pending_sends.push(RemotePendingSend {
            request_id: key.clone(),
            text: text.to_owned(),
            seen,
            at: self.now_ms,
            queued: running,
            accepted: false,
        });
        Some(RemoteBotChatEffect::BotSend {
            host_id: self.host_id.clone(),
            resource_id: self.bot_id.clone(),
            idempotency_key: key,
            body: serde_json::json!({ "text": text }),
        })
    }

    pub fn clear_attachments(&mut self) {
        self.attached_photos = 0;
        self.attachment_names.clear();
    }

    pub fn attach_photo(&mut self, name: &str) {
        self.attached_photos += 1;
        self.attachment_names.push(name.to_owned());
    }

    pub fn send_handoff_note(
        &mut self,
        handoff: &RemoteBotHandoff,
        text: &str,
    ) -> Result<Option<RemoteBotChatEffect>, String> {
        if handoff.kind == "sign_in" {
            return Err(format!("Finish signing in on {}, or skip it.", self.host_name));
        }
        if !handoff.takes_note {
            return Err(format!("This card takes no note, so a password or code never reaches {}.", self.bot_name));
        }
        if self.attached_photos > 0 {
            return Err("Send photos after you answer the card.".to_owned());
        }
        let note = text.trim();
        if note.chars().count() > 4_000 {
            return Err("Keep the note under 4,000 characters.".to_owned());
        }
        if self.handoff_answer_in_flight.contains_key(&handoff.wait_id) {
            return Err("Your answer to this card is still on its way.".to_owned());
        }
        let key = match self.handoff_unsettled.take() {
            Some((wait, outcome, prev_note, key))
                if wait == handoff.wait_id
                    && outcome == "done"
                    && prev_note.as_deref() == (!note.is_empty()).then_some(note) =>
            {
                key
            }
            _ => self.next_key("key"),
        };
        self.handoff_answer_in_flight.insert(handoff.wait_id.clone(), key.clone());
        self.handoff_in_flight = true;
        let mut body = serde_json::json!({ "outcome": "done" });
        if !note.is_empty() {
            body["note"] = Value::String(note.to_owned());
        }
        Ok(Some(RemoteBotChatEffect::AnswerHandoff {
            host_id: self.host_id.clone(),
            resource_id: self.bot_id.clone(),
            item_id: handoff.wait_id.clone(),
            idempotency_key: key,
            body,
        }))
    }

    pub fn answer_handoff(&mut self, handoff: &RemoteBotHandoff, outcome: &str) -> Option<RemoteBotChatEffect> {
        if self.handoff_in_flight || self.handoff_answer_in_flight.contains_key(&handoff.wait_id) {
            return None;
        }
        let key = match self.handoff_unsettled.take() {
            Some((wait, prev_outcome, prev_note, key))
                if wait == handoff.wait_id && prev_outcome == outcome && prev_note.is_none() =>
            {
                key
            }
            _ => self.next_key("key"),
        };
        self.handoff_answer_in_flight.insert(handoff.wait_id.clone(), key.clone());
        self.handoff_in_flight = true;
        Some(RemoteBotChatEffect::AnswerHandoff {
            host_id: self.host_id.clone(),
            resource_id: self.bot_id.clone(),
            item_id: handoff.wait_id.clone(),
            idempotency_key: key,
            body: serde_json::json!({ "outcome": outcome }),
        })
    }

    pub fn on_handoff_answer(
        &mut self,
        wait_id: &str,
        outcome: &str,
        note: Option<&str>,
        result: Result<(), (Option<String>, Option<String>)>,
    ) {
        let key = self.handoff_answer_in_flight.remove(wait_id).unwrap_or_default();
        self.handoff_in_flight = !self.handoff_answer_in_flight.is_empty();
        match result {
            Ok(()) => {
                self.handoff_unsettled = None;
                if outcome == "done" && note.is_some() {
                    self.draft.clear();
                }
                self.settled_handoff = Some((wait_id.to_owned(), self.handoff_generation));
                if let Some(session) = &mut self.session
                    && session.handoff.as_ref().is_some_and(|h| h.wait_id == wait_id)
                {
                    session.handoff = None;
                }
            }
            Err((remote_code, code)) => {
                if remote_code.as_deref() == Some("handoff_expired") {
                    self.settled_handoff = Some((wait_id.to_owned(), self.handoff_generation));
                    if let Some(session) = &mut self.session
                        && session.handoff.as_ref().is_some_and(|h| h.wait_id == wait_id)
                    {
                        session.handoff = None;
                    }
                    self.toasts.push(("info".to_owned(), "That card was already answered or closed.".to_owned()));
                    return;
                }
                if code.as_deref() == Some("outcome_unknown") {
                    self.handoff_unsettled =
                        Some((wait_id.to_owned(), outcome.to_owned(), note.map(str::to_owned), key));
                    self.toasts.push((
                        "error".to_owned(),
                        format!("{} may not have received that. Check the chat before trying again.", self.host_name),
                    ));
                    return;
                }
                self.toasts.push(("error".to_owned(), "Aiden couldn’t send that answer.".to_owned()));
            }
        }
    }

    pub fn on_handoff_open(&mut self, wait_id: &str, opened: &str, error: Option<&str>) {
        self.handoff_in_flight = false;
        if let Some(err) = error {
            self.toasts.push(("error".to_owned(), err.to_owned()));
            return;
        }
        if opened == "none" {
            let sign_in = self.handoff().is_some_and(|h| h.kind == "sign_in");
            let msg =
                if sign_in { "Aiden couldn’t open the sign-in page." } else { "Aiden couldn’t open that page." };
            self.toasts.push(("error".to_owned(), msg.to_owned()));
        }
        let _ = wait_id;
    }

    pub fn on_pause_result(&mut self, paused: bool, ok: bool, message: Option<&str>) {
        if !ok {
            if let Some(msg) = message {
                self.toasts.push(("error".to_owned(), msg.to_owned()));
            }
        } else if let Some(session) = &mut self.session {
            session.paused = paused;
            if paused {
                session.snapshot.state = BotSessionState::Idle;
            }
        }
    }

    // ---- Questions / approvals / access / plans ------------------------------------------

    pub fn on_approval_answer(&mut self, wait_id: &str, decision: &str, ok: bool, error: Option<&str>) {
        self.approving_wait = None;
        if ok {
            self.settled_approval = Some((wait_id.to_owned(), self.approval_generation));
            self.approval_status =
                Some(if decision == "deny" { "Denied".to_owned() } else { "Allowed once".to_owned() });
            if let Some(session) = &mut self.session
                && session.approval.as_ref().is_some_and(|a| a.wait_id == wait_id)
            {
                session.approval = None;
            }
        } else if let Some(err) = error {
            self.toasts.push(("error".to_owned(), err.to_owned()));
        }
    }

    pub fn approval_shortcut(&mut self, allow: bool) -> Option<RemoteBotChatEffect> {
        let approval = self.approval()?.clone();
        if allow && !approval.can_allow {
            return None;
        }
        if self.approving_wait.is_some() {
            return None;
        }
        self.approving_wait = Some(approval.wait_id.clone());
        Some(RemoteBotChatEffect::RespondApproval {
            host_id: self.host_id.clone(),
            resource_id: approval.wait_id.clone(),
            idempotency_key: self.next_key("key"),
            body: serde_json::json!({ "decision": if allow { "allow" } else { "deny" } }),
        })
    }

    pub fn on_question_answer(&mut self, wait_id: &str, ok: bool, error: Option<&str>) {
        self.question_answering = false;
        if ok {
            self.settled_question = Some((wait_id.to_owned(), self.question_generation));
            self.question_choice = None;
            self.question_custom_open = false;
            self.question_custom.clear();
        } else if let Some(err) = error {
            self.toasts.push(("error".to_owned(), err.to_owned()));
        }
    }

    pub fn on_access_answer(&mut self, wait_id: &str, ok: bool, remote_code: Option<&str>, error: Option<&str>) {
        self.access_busy = None;
        if ok {
            self.settled_access = Some(wait_id.to_owned());
            if let Some(session) = &mut self.session
                && session.snapshot.access_request.as_ref().is_some_and(|a| a.wait_id == wait_id)
            {
                session.snapshot.access_request = None;
            }
        } else if remote_code == Some("access_request_expired") {
            self.settled_access = Some(wait_id.to_owned());
            self.toasts.push(("info".to_owned(), "That card was already answered or closed.".to_owned()));
        } else if let Some(err) = error {
            self.toasts.push(("error".to_owned(), err.to_owned()));
        }
    }

    pub fn on_plan_answer(
        &mut self,
        plan_id: &str,
        decision: &str,
        result: Result<String, String>,
        remote_code: Option<&str>,
    ) {
        self.plan_errors.remove(plan_id);
        match result {
            Ok(_) => {
                if decision != "stop" {
                    self.settled_plan = Some(plan_id.to_owned());
                    if let Some(session) = &mut self.session
                        && session.snapshot.plan.as_ref().is_some_and(|p| p.plan_id == plan_id && p.status == "pending")
                    {
                        session.snapshot.plan = None;
                    }
                }
            }
            Err(err) => {
                let _ = remote_code;
                self.plan_errors.insert(plan_id.to_owned(), err);
            }
        }
    }

    pub fn on_proposal_answer(
        &mut self,
        proposal_id: &str,
        decision: &str,
        status: Option<String>,
        routine_id: Option<String>,
        error: Option<&str>,
    ) {
        self.proposal_busy = None;
        if let Some(err) = error {
            self.toasts.push(("error".to_owned(), err.to_owned()));
            return;
        }
        if let Some(status) = status {
            self.proposal_receipts.insert(proposal_id.to_owned(), ProposalReceipt { status, routine_id });
        } else if decision == "dismiss" {
            self.proposal_receipts
                .insert(proposal_id.to_owned(), ProposalReceipt { status: "dismissed".to_owned(), routine_id: None });
        }
    }

    pub fn on_withdraw_queued(&mut self, submission_id: &str, result: Result<(String, Option<u16>), String>) {
        if let Ok((outcome, _)) = result
            && outcome == "started"
        {
            self.toasts.push(("info".to_owned(), "That message already started, so it stays.".to_owned()));
        }
        let _ = submission_id;
    }

    pub fn on_withdraw_result(&mut self, submission_id: &str, ok: bool, outcome: Option<&str>, status: Option<u16>) {
        self.removed_queued.remove(submission_id);
        if ok {
            if outcome == Some("started") {
                self.toasts.push(("info".to_owned(), "That message already started, so it stays.".to_owned()));
            }
        } else if status == Some(404) {
            self.toasts.push((
                "info".to_owned(),
                format!("Update Aiden on {} to remove a waiting message from here.", self.host_name),
            ));
        } else {
            self.toasts.push(("error".to_owned(), "Aiden couldn’t remove that message.".to_owned()));
        }
        let _ = submission_id;
    }

    pub fn on_load_older(&mut self, result: Result<RemoteBotSessionEntriesPage, (Option<u16>, Option<String>)>) {
        self.loading_older = false;
        match result {
            Ok(page) => {
                if let Some(view) = &self.session {
                    let next = with_older_remote_bot_entries(view, &page);
                    let entries_len = next.snapshot.entries.len();
                    self.session = Some(next);
                    if entries_len != self.last_snapshot_entries_len {
                        self.last_snapshot_entries_len = entries_len;
                        if let Some(snapshot) = &self.session {
                            let snap = snapshot.snapshot.clone();
                            self.request_missing_images(&snap);
                        }
                    }
                }
            }
            Err((status, code)) => {
                let gone = status == Some(404) || code.as_deref() == Some("not_found");
                if gone {
                    self.older_on_host_only = true;
                } else {
                    self.toasts.push(("error".to_owned(), "Aiden couldn’t load older messages.".to_owned()));
                }
            }
        }
    }

    pub fn remove_queued(&mut self, submission_id: &str) -> RemoteBotChatEffect {
        self.removed_queued.insert(submission_id.to_owned());
        RemoteBotChatEffect::WithdrawQueued {
            host_id: self.host_id.clone(),
            resource_id: self.bot_id.clone(),
            item_id: submission_id.to_owned(),
            idempotency_key: self.next_key("key"),
            body: serde_json::json!({}),
        }
    }

    pub fn handle_action(&mut self, action: RemoteBotChatAction) -> Vec<RemoteBotChatEffect> {
        let mut effects = Vec::new();
        match action {
            RemoteBotChatAction::Send => match self.send(None) {
                Ok(Some(e)) => effects.push(e),
                Ok(None) => {}
                Err(err) => {
                    self.error = Some(err.clone());
                    self.toasts.push(("error".to_owned(), err));
                }
            },
            RemoteBotChatAction::Queue => match self.send(Some("queue")) {
                Ok(Some(e)) => effects.push(e),
                Ok(None) => {}
                Err(err) => self.error = Some(err),
            },
            RemoteBotChatAction::Steer => match self.send(Some("steer")) {
                Ok(Some(e)) => effects.push(e),
                Ok(None) => {}
                Err(err) => self.error = Some(err),
            },
            RemoteBotChatAction::Stop => {
                effects.push(RemoteBotChatEffect::BotStop {
                    host_id: self.host_id.clone(),
                    resource_id: self.bot_id.clone(),
                    idempotency_key: self.next_key("key"),
                });
            }
            RemoteBotChatAction::RetryFailed { text, .. } => {
                if let Some(e) = self.retry_failed(&text) {
                    effects.push(e);
                }
            }
            RemoteBotChatAction::AnswerApproval { wait_id, decision } => {
                if self.approving_wait.is_some() {
                    return effects;
                }
                self.approving_wait = Some(wait_id.clone());
                effects.push(RemoteBotChatEffect::RespondApproval {
                    host_id: self.host_id.clone(),
                    resource_id: wait_id,
                    idempotency_key: self.next_key("key"),
                    body: serde_json::json!({ "decision": decision }),
                });
            }
            RemoteBotChatAction::AnswerHandoff { wait_id, outcome, note } => {
                if let Some(h) = self.handoff().cloned() {
                    if note.is_some() {
                        let text = self.draft.clone();
                        match self.send_handoff_note(&h, &text) {
                            Ok(Some(e)) => effects.push(e),
                            Ok(None) => {}
                            Err(err) => {
                                self.error = Some(err.clone());
                                self.toasts.push(("error".to_owned(), err));
                            }
                        }
                    } else if h.wait_id == wait_id
                        && let Some(e) = self.answer_handoff(&h, &outcome)
                    {
                        effects.push(e);
                    }
                }
            }
            RemoteBotChatAction::TakeHandoff { wait_id, url } => {
                if !self.handoff_taken.contains(&wait_id) {
                    self.handoff_taken.insert(wait_id.clone());
                }
                if let Some(url) = url {
                    effects.push(RemoteBotChatEffect::OpenExternal { url });
                }
            }
            RemoteBotChatAction::FinishHandoffOnHost { wait_id } => {
                self.handoff_taken.insert(wait_id.clone());
                effects.push(RemoteBotChatEffect::HandoffOpenOnMac {
                    host_id: self.host_id.clone(),
                    resource_id: self.bot_id.clone(),
                    item_id: wait_id,
                    idempotency_key: self.next_key("key"),
                });
            }
            RemoteBotChatAction::AnswerAccess { wait_id, choice } => {
                self.access_busy = Some(wait_id.clone());
                effects.push(RemoteBotChatEffect::AnswerAccess {
                    host_id: self.host_id.clone(),
                    resource_id: self.bot_id.clone(),
                    item_id: wait_id,
                    idempotency_key: self.next_key("key"),
                    body: serde_json::json!({ "choice": choice }),
                });
            }
            RemoteBotChatAction::AnswerPlan { plan_id, decision } => {
                effects.push(RemoteBotChatEffect::RespondPlan {
                    host_id: self.host_id.clone(),
                    resource_id: self.bot_id.clone(),
                    item_id: plan_id,
                    idempotency_key: self.next_key("key"),
                    body: serde_json::json!({ "decision": decision }),
                });
            }
            RemoteBotChatAction::SelectQuestionOption { label }
            | RemoteBotChatAction::ChooseQuestionOption { label } => {
                self.question_choice = Some(label);
            }
            RemoteBotChatAction::ToggleQuestionCustom => {
                self.question_custom_open = !self.question_custom_open;
            }
            RemoteBotChatAction::SubmitQuestion | RemoteBotChatAction::AnswerQuestion => {
                let Some(question) = self.question_data() else { return effects };
                if self.question_answering {
                    return effects;
                }
                let answer = if self.question_custom_open {
                    let text = self.question_custom.trim();
                    if text.is_empty() {
                        return effects;
                    }
                    ("custom", text.to_owned())
                } else {
                    match &self.question_choice {
                        Some(choice) => ("option", choice.clone()),
                        None => return effects,
                    }
                };
                self.question_answering = true;
                effects.push(RemoteBotChatEffect::AnswerQuestion {
                    host_id: self.host_id.clone(),
                    resource_id: self.bot_id.clone(),
                    item_id: question.wait_id.clone(),
                    idempotency_key: self.next_key("key"),
                    body: serde_json::json!({
                        "version": 1,
                        "promptId": question.wait_id,
                        "cancelled": false,
                        "answers": [{ "questionIndex": 0, "kind": answer.0, "answer": answer.1 }],
                    }),
                });
            }
            RemoteBotChatAction::LoadOlder => {
                if !self.loading_older && !self.older_on_host_only {
                    self.loading_older = true;
                    let before =
                        self.session.as_ref().and_then(|v| v.snapshot.entries.first()).map(|e| e.id().to_owned());
                    effects.push(RemoteBotChatEffect::LoadOlder {
                        host_id: self.host_id.clone(),
                        bot_id: self.bot_id.clone(),
                        before,
                    });
                }
            }
            RemoteBotChatAction::Reload => {
                effects.push(RemoteBotChatEffect::ReloadSession {
                    host_id: self.host_id.clone(),
                    bot_id: self.bot_id.clone(),
                });
            }
            RemoteBotChatAction::Pause => {
                self.more_menu_open = false;
                effects.push(RemoteBotChatEffect::BotPause {
                    host_id: self.host_id.clone(),
                    resource_id: self.bot_id.clone(),
                    idempotency_key: self.next_key("key"),
                });
            }
            RemoteBotChatAction::Resume => {
                self.more_menu_open = false;
                effects.push(RemoteBotChatEffect::BotUnpause {
                    host_id: self.host_id.clone(),
                    resource_id: self.bot_id.clone(),
                    idempotency_key: self.next_key("key"),
                });
            }
            RemoteBotChatAction::RemoveQueued { submission_id } => {
                effects.push(self.remove_queued(&submission_id));
            }
            RemoteBotChatAction::RespondProposal { proposal_id, decision } => {
                if self.proposal_busy.is_some() {
                    return effects;
                }
                self.proposal_busy = Some(proposal_id.clone());
                effects.push(RemoteBotChatEffect::RespondProposal {
                    host_id: self.host_id.clone(),
                    resource_id: self.bot_id.clone(),
                    item_id: proposal_id,
                    idempotency_key: self.next_key("key"),
                    body: serde_json::json!({ "decision": decision }),
                });
            }
            RemoteBotChatAction::MessageMenuToggle { id } => {
                self.message_menu = id;
            }
            RemoteBotChatAction::Copy { text } => {
                effects.push(RemoteBotChatEffect::CopyText { text });
                self.message_menu = None;
            }
            RemoteBotChatAction::Reply { text } => {
                let quote = bot_reply_quote(&text);
                self.draft = format!("{quote}{}", self.draft);
                self.message_menu = None;
            }
            RemoteBotChatAction::ToggleMoreMenu => {
                self.more_menu_open = !self.more_menu_open;
            }
            RemoteBotChatAction::ApprovalShortcutAllow => {
                if let Some(e) = self.approval_shortcut(true) {
                    effects.push(e);
                }
            }
            RemoteBotChatAction::ApprovalShortcutDeny => {
                if let Some(e) = self.approval_shortcut(false) {
                    effects.push(e);
                }
            }
            RemoteBotChatAction::NeedsYouNext => {
                let ordered = self.slot_keys();
                if !ordered.is_empty() {
                    let index = self
                        .needs_you_choice
                        .as_ref()
                        .and_then(|chosen| ordered.iter().position(|(key, _)| key == chosen))
                        .unwrap_or(0);
                    let next = (index + 1) % ordered.len();
                    self.needs_you_choice = Some(ordered[next].0.clone());
                }
            }
            RemoteBotChatAction::NeedsYouPrevious => {
                let ordered = self.slot_keys();
                if !ordered.is_empty() {
                    let index = self
                        .needs_you_choice
                        .as_ref()
                        .and_then(|chosen| ordered.iter().position(|(key, _)| key == chosen))
                        .unwrap_or(0);
                    let prev = (index + ordered.len() - 1) % ordered.len();
                    self.needs_you_choice = Some(ordered[prev].0.clone());
                }
            }
        }
        effects
    }
}

impl RemoteBotChatViewState {
    /// Applies an action and keeps the composer's edit buffer in step with programmatic draft edits.
    pub fn dispatch(&mut self, action: RemoteBotChatAction, edit: &mut TextEdit) -> Vec<RemoteBotChatEffect> {
        let draft_before = self.draft.clone();
        let effects = self.handle_action(action);
        if self.draft != draft_before && self.draft != edit.text {
            *edit = TextEdit::new(self.draft.clone());
        }
        effects
    }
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

#[allow(clippy::too_many_arguments, reason = "mirrors the React component's props")]
/// Renders `RemoteBotChatView` (`remote-bot-chat-view.tsx`).
pub fn remote_bot_chat_view<S: 'static>(
    state: &RemoteBotChatViewState,
    edits: &TextEdit,
    edits_access: fn(&mut S) -> &mut TextEdit,
    on_action: Cb<S>,
    on_text: crate::ActionCallback<S, String>,
    p: &Pal,
    t: &Type,
) -> El {
    let mut root = col().key("remote-bot-chat-view").gap(8.0).padding(12.0).focusable(true);

    if state.host_unpaired {
        let cb = on_action.clone();
        let all = button(
            "rb-all-bots",
            "All Bots",
            Variant::Filled,
            Size::Medium,
            false,
            cb,
            RemoteBotChatAction::Reload,
            p,
            t,
        );
        return root.child(
            col()
                .key("rb-unpaired")
                .gap(6.0)
                .child(styled("This device isn't paired anymore".to_owned(), t.strong, p.text))
                .child(styled("Pair it again in Settings to use its Bots here.".to_owned(), t.small, p.text2))
                .child(all),
        );
    }

    if !state.shares_sessions() {
        let f: Vec<&str> = state.host_features.iter().map(String::as_str).collect();
        let copy = remote_bot_session_gap_description(&f, &state.host_name);
        let cb = on_action.clone();
        let all = button(
            "rb-all-bots",
            "All Bots",
            Variant::Filled,
            Size::Medium,
            false,
            cb,
            RemoteBotChatAction::Reload,
            p,
            t,
        );
        return root.child(
            col()
                .key("rb-not-shared")
                .gap(6.0)
                .child(styled("This Bot's chat isn't shared".to_owned(), t.strong, p.text))
                .child(styled(copy, t.small, p.text2))
                .child(all),
        );
    }

    if state.gone {
        let cb = on_action.clone();
        let all = button(
            "rb-all-bots",
            "All Bots",
            Variant::Filled,
            Size::Medium,
            false,
            cb,
            RemoteBotChatAction::Reload,
            p,
            t,
        );
        return root.child(
            col()
                .key("rb-gone")
                .gap(6.0)
                .child(styled("Bot not found".to_owned(), t.strong, p.text))
                .child(styled(
                    format!(
                        "This Bot may have been deleted on {}, or this computer may no longer use it.",
                        state.host_name
                    ),
                    t.small,
                    p.text2,
                ))
                .child(all),
        );
    }

    if state.session.is_none() {
        if let Some(failed) = &state.failed {
            let cb = on_action.clone();
            let retry = button(
                "rb-try-again",
                "Try again",
                Variant::Accent,
                Size::Medium,
                false,
                cb,
                RemoteBotChatAction::Reload,
                p,
                t,
            );
            return root.child(
                col()
                    .key("rb-open-failed")
                    .role("alert")
                    .label("This chat didn’t open")
                    .gap(6.0)
                    .child(styled("This chat didn’t open".to_owned(), t.strong, p.text))
                    .child(styled(failed.clone(), t.small, p.text2))
                    .child(retry),
            );
        }
        return root.child(el().key("rb-loading").role("status").label("Loading chat").child(styled(
            "Loading…".to_owned(),
            t.small,
            p.text2,
        )));
    }

    if state.snapshot_state_kind() == Some("needs_model") {
        return root.child(
            col()
                .key("rb-needs-model")
                .gap(6.0)
                .child(styled(format!("{} needs an AI model", state.bot_name).to_owned(), t.strong, p.text))
                .child(styled(
                    format!("Choose a model for {} on {}.", state.bot_name, state.host_name),
                    t.small,
                    p.text2,
                )),
        );
    }

    let Some(session) = state.session.as_ref() else {
        return root;
    };
    let snapshot = &session.snapshot;
    let running = snapshot.state.is_running();
    let paused = state.paused();

    // Header title ("Planner on Studio") and actions (More menu for hand-off hosts).
    root = root.child(
        row()
            .key("rb-header")
            .gap(8.0)
            .items_center()
            .child(styled(state.bot_name.clone(), t.strong, p.text))
            .child(styled(format!("on {}", state.host_name), t.small, p.text3)),
    );
    if state.serves_handoffs() && state.session.is_some() {
        let cb_open = on_action.clone();
        let label = format!("More for {}", state.bot_name);
        let menu_btn = Button::<S>::new("rb-more", "More")
            .aria_label(label.clone())
            .icon(&aiden_icons::lucide::ELLIPSIS)
            .icon_only()
            .size(Size::Small)
            .variant(Variant::Bar)
            .on_press(move |s: &mut S, _tx: &mut Tx| {
                cb_open(s, RemoteBotChatAction::ToggleMoreMenu);
            })
            .build(p, t);
        root = root.child(menu_btn);
        if state.more_menu_open {
            let item_label = if paused { "Resume Bot" } else { "Pause Bot" };
            let cb_item = on_action.clone();
            let action = if paused { RemoteBotChatAction::Resume } else { RemoteBotChatAction::Pause };
            root = root.child(
                el().key("rb-more-menu").role("menu").label(label).child(
                    el().key("rb-more-pause")
                        .role("menuitem")
                        .label(item_label)
                        .focusable(true)
                        .on_press(move |s: &mut S| cb_item(s, action.clone()))
                        .child(styled(item_label.to_owned(), t.small, p.text)),
                ),
            );
        }
    }

    // Reconnecting notice and Load older row above the transcript.
    if state.stream == "waiting" {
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
                state.loading_older,
                cb,
                RemoteBotChatAction::LoadOlder,
                p,
                t,
            ));
        }
    }

    // ---- Transcript -----------------------------------------------------------------------
    let rows = state.transcript_rows();
    let mut transcript = col().key("remote-bot-transcript").role("region").label("Chat").gap(6.0);
    for row_item in &rows {
        match row_item {
            crate::transcript_rows::BotTranscriptRow::User { id, text: body } => {
                transcript = transcript.child(styled(body.clone(), t.regular, p.text).key(format!("rb-u-{id}")));
            }
            crate::transcript_rows::BotTranscriptRow::Assistant { id, text: body, .. } => {
                transcript = transcript.child(styled(body.clone(), t.regular, p.text).key(format!("rb-a-{id}")));
            }
            crate::transcript_rows::BotTranscriptRow::Routine { id, label, text: body } => {
                transcript = transcript.child(
                    col().key(format!("rb-routine-{id}")).child(styled(label.clone(), t.small, p.text2)).child(styled(
                        body.clone(),
                        t.regular,
                        p.text,
                    )),
                );
            }
            crate::transcript_rows::BotTranscriptRow::Queued { id, submission_id, text: body } => {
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
                        state.removed_queued.contains(submission_id),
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
            crate::transcript_rows::BotTranscriptRow::Failed { id, retry_text, error_message } => {
                let mut children: Vec<El> = vec![styled(
                    error_message.clone().unwrap_or_else(|| "Couldn’t finish that reply.".to_owned()),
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
            crate::transcript_rows::BotTranscriptRow::Image { id, name, data, .. } => {
                if data.is_empty() {
                    transcript = transcript.child(styled(name.clone(), t.small, p.text2).key(format!("rb-img-{id}")));
                } else {
                    transcript = transcript
                        .child(el().key(format!("rb-img-{id}")).role("img").label(name.clone()).size(40.0, 40.0));
                }
            }
            crate::transcript_rows::BotTranscriptRow::MemoryUpdate { id } => {
                transcript = transcript.child(el().key(format!("rb-mem-{id}")).child(styled(
                    "Memory updated".to_owned(),
                    t.small,
                    p.text2,
                )));
            }
            crate::transcript_rows::BotTranscriptRow::RoutineProposal { id, proposal, status, routine_id, .. } => {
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
                    let busy = state.proposal_busy.as_deref() == Some(proposal_id.as_str());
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
                        .gap(4.0)
                        .child(styled("Add a routine?".to_owned(), t.strong, p.text))
                        .child(styled(format!("{name} · {label_when}"), t.small, p.text))
                        .child(styled(prompt, t.small, p.text2))
                        .child(row().gap(8.0).child(not_now).child(add));
                    if !routine_id.is_none() {
                        let _ = routine_id;
                    }
                    transcript = transcript.child(card);
                }
            }
            crate::transcript_rows::BotTranscriptRow::Connect { id, card } => {
                let plugin_id = json_str(card, "pluginId").unwrap_or_default();
                let name = plugin_name(&plugin_id);
                let reason = json_str(card, "reason").unwrap_or_default();
                let status = json_str(card, "status").unwrap_or_else(|| "pending".to_owned());
                transcript = transcript.child(
                    col()
                        .key(format!("rb-connect-{id}"))
                        .role("group")
                        .label(name.clone())
                        .gap(4.0)
                        .child(styled(name.clone(), t.small, p.text))
                        .child(styled(
                            if status == "connected" {
                                "Connected".to_owned()
                            } else if status == "dismissed" {
                                "Not connected".to_owned()
                            } else {
                                reason
                            },
                            t.small,
                            p.text2,
                        )),
                );
            }
            crate::transcript_rows::BotTranscriptRow::Stopped { id } => {
                transcript = transcript.child(el().key(format!("rb-stopped-{id}")).role("note").child(styled(
                    "You stopped this reply.".to_owned(),
                    t.small,
                    p.text3,
                )));
            }
            crate::transcript_rows::BotTranscriptRow::HandoffResult { id, text: body, note, .. } => {
                let mut node =
                    col().key(format!("rb-handoff-result-{id}")).child(styled(body.clone(), t.regular, p.text));
                if let Some(note) = note {
                    node = node.child(styled(note.clone(), t.small, p.text2));
                }
                transcript = transcript.child(node);
            }
            crate::transcript_rows::BotTranscriptRow::Notice { id, .. } => {
                transcript = transcript.child(
                    styled("I got interrupted while working on this.".to_owned(), t.small, p.text3)
                        .key(format!("rb-notice-{id}")),
                );
            }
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

    // Active plan checklist (in the transcript area under it in the TS component).
    if let Some(plan) = state.active_plan() {
        let busy = false;
        let cb_stop = on_action.clone();
        let stop = button(
            "rb-plan-stop",
            "Stop plan",
            Variant::Filled,
            Size::Small,
            busy,
            cb_stop,
            RemoteBotChatAction::AnswerPlan { plan_id: plan.plan_id.clone(), decision: "stop".to_owned() },
            p,
            t,
        );
        let mut card = col()
            .key("rb-active-plan")
            .role("group")
            .label(format!("{}’s approved plan", state.bot_name))
            .gap(4.0)
            .child(styled("Approved".to_owned(), t.small, p.text3))
            .child(styled(plan.title.clone(), t.strong, p.text))
            .child(styled(plan.why.clone(), t.small, p.text2));
        let mut steps = col().key("rb-plan-steps").role("list").label("Plan steps");
        for step in &plan.steps {
            let mark = match step.status.as_str() {
                "done" => "Done",
                "skipped" => "Skipped",
                _ => "Pending",
            };
            steps = steps.child(
                row().role("listitem").gap(4.0).child(styled(mark.to_owned(), t.small, p.text3)).child(styled(
                    step.text.clone(),
                    t.small,
                    p.text,
                )),
            );
        }
        card = card.child(steps).child(stop);
        if let Some(err) = state.plan_errors.get(&plan.plan_id) {
            card = card.child(el().key("rb-plan-error").role("alert").child(styled(
                err.clone(),
                t.small,
                p.status(Tone::Red).ink,
            )));
        }
        root = root.child(card);
    }

    if paused {
        let cb_resume = on_action.clone();
        let title = format!("{} is paused.", state.bot_name);
        let resume = button(
            "rb-resume-btn",
            "Resume",
            Variant::Accent,
            Size::Small,
            false,
            cb_resume,
            RemoteBotChatAction::Resume,
            p,
            t,
        );
        root = root.child(
            col()
                .key("rb-paused-card")
                .role("group")
                .label(title.clone())
                .gap(4.0)
                .child(styled(title.clone(), t.strong, p.text))
                .child(styled(
                    format!("{} won’t reply or run routines until you resume it.", state.bot_name),
                    t.small,
                    p.text2,
                ))
                .child(resume),
        );
    } else if state.serves_handoffs() && state.snapshot_state_kind() != Some("unavailable") {
        let cb_pause = on_action.clone();
        root = root.child(button(
            "rb-pause-btn",
            "Pause Bot",
            Variant::Transparent,
            Size::Small,
            false,
            cb_pause,
            RemoteBotChatAction::Pause,
            p,
            t,
        ));
    }

    if snapshot.state.is_interrupted() && !paused {
        let cb_resume = on_action.clone();
        let cb_dismiss = on_action.clone();
        root = root.child(
            col()
                .key("rb-interrupted-card")
                .role("group")
                .label(format!("{} was interrupted", state.bot_name))
                .gap(4.0)
                .child(styled("I got interrupted while working on this.".to_owned(), t.strong, p.text))
                .child(
                    row()
                        .gap(8.0)
                        .child(button(
                            "rb-interrupted-resume",
                            "Resume",
                            Variant::Accent,
                            Size::Small,
                            false,
                            cb_resume,
                            RemoteBotChatAction::Resume,
                            p,
                            t,
                        ))
                        .child(button(
                            "rb-interrupted-dismiss",
                            "Skip",
                            Variant::Transparent,
                            Size::Small,
                            false,
                            cb_dismiss,
                            RemoteBotChatAction::Resume,
                            p,
                            t,
                        )),
                ),
        );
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
    let mut slot = col().key("rb-needs-you-slot").gap(6.0);
    let mut slot_has_card = false;
    if let Some(key) = &current_key {
        if let Some(wait_id) = key.strip_prefix("handoff:")
            && let Some(handoff) = state.handoff().filter(|h| h.wait_id == wait_id)
        {
            slot = slot.child(remote_handoff_card(state, handoff, &on_action, p, t));
            slot_has_card = true;
        } else if let Some(wait_id) = key.strip_prefix("approval:") {
            if let Some(approval) = state.approval().filter(|a| a.wait_id == wait_id) {
                slot = slot.child(remote_approval_card(state, approval, &on_action, p, t));
                slot_has_card = true;
            }
        } else if let Some(wait_id) = key.strip_prefix("access:") {
            if let Some(acc) = state.access_request().filter(|a| a.wait_id == wait_id) {
                slot = slot.child(remote_access_card(state, acc, &on_action, p, t));
                slot_has_card = true;
            }
        } else if key.starts_with("plan:")
            && let Some(plan) = state.pending_plan()
        {
            slot = slot.child(remote_plan_card(state, plan, &on_action, p, t));
            slot_has_card = true;
        }
    }
    if slot_has_card {
        root = root.child(slot);
    }

    // ---- Approval status line / question / composer ---------------------------------------
    if let Some(status) = &state.approval_status {
        root =
            root.child(el().key("rb-approval-status").role("status").child(styled(status.clone(), t.small, p.text2)));
    }
    let question_on_show = state.question_data().is_some() && state.question_on_show();
    if question_on_show {
        if let Some(question) = state.question_data()
            && let Some(q) = question.questions.first()
        {
            let mut qcard = col().key("rb-question-card").gap(6.0);
            qcard = qcard.child(el().key("rb-question-title").role("heading").label(q.question.clone()).child(styled(
                q.question.clone(),
                t.strong,
                p.text,
            )));
            for option in &q.options {
                let selected = state.question_choice.as_deref() == Some(option.label.as_str());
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
                    state.question_answering,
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
                state.question_answering,
                cb_custom,
                RemoteBotChatAction::ToggleQuestionCustom,
                p,
                t,
            ));
            if state.question_custom_open {
                let cb_text = on_text.clone();
                let input = text_input(edits, t.regular)
                    .key("rb-question-custom")
                    .label(format!("Custom answer for {}", q.question))
                    .color(p.text)
                    .on_edit(edit_access(edits_access))
                    .on_input_change(move |s: &mut S, _tx| {
                        let value = edits_access(s).text.clone();
                        cb_text(s, value);
                    });
                qcard = qcard.child(input);
            }
            let can_submit = if state.question_custom_open {
                !state.question_custom.trim().is_empty()
            } else {
                state.question_choice.is_some()
            };
            let cb_submit = on_action.clone();
            qcard = qcard.child(button(
                "rb-question-submit",
                "Submit",
                Variant::Accent,
                Size::Small,
                !can_submit || state.question_answering,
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
        let cb_enter = on_action.clone();
        let input = text_input(edits, t.regular)
            .key("rb-composer")
            .role("textbox")
            .label(placeholder.clone())
            .placeholder(placeholder, p.text2)
            .color(p.text)
            .on_edit(edit_access(edits_access))
            .on_input_change(move |s: &mut S, _tx| {
                let value = edits_access(s).text.clone();
                cb_text(s, value);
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
        root = root.child(input);
        if state.attached_photos > 0 {
            let label = if state.attached_photos == 1 {
                "1 attachment is ready.".to_owned()
            } else {
                format!("{} attachments are ready.", state.attached_photos)
            };
            root = root.child(styled(label, t.small, p.text2));
        }
        let mut actions = row().key("rb-composer-actions").gap(6.0).items_center();
        if running && !has_handoff {
            if offers_queue {
                let cb_q = on_action.clone();
                let q = button(
                    "rb-busy-send",
                    "Queue",
                    Variant::Accent,
                    Size::Small,
                    state.draft.trim().is_empty(),
                    cb_q,
                    RemoteBotChatAction::Queue,
                    p,
                    t,
                )
                .label("Queue message");
                actions = actions.child(q);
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
            let disabled = blocked || (state.draft.trim().is_empty() && state.attached_photos == 0);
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
        root = root.child(actions);
    }

    if let Some(err) = &state.error {
        root =
            root.child(el().key("rb-error").role("alert").child(styled(err.clone(), t.small, p.status(Tone::Red).ink)));
    }
    if !state.toasts.is_empty() {
        let mut stack = col().key("rb-toasts").gap(2.0);
        for (i, (_, msg)) in state.toasts.iter().enumerate() {
            stack = stack.child(el().key(format!("rb-toast-{i}")).child(styled(msg.clone(), t.small, p.text)));
        }
        root = root.child(stack);
    }

    // Keyboard approval shortcuts on the root (⌘⌫ denies; ⌘↩ allows only when canAllow).
    let cb_keys = on_action.clone();
    root = root.on_key(move |s: &mut S, ev: &KeyEvent, _tx: &mut Tx| {
        if ev.key != Key::Enter && ev.key != Key::Backspace {
            return false;
        }
        if ev.mods.alt || ev.mods.shift {
            return false;
        }
        if !ev.mods.cmd && !ev.mods.ctrl {
            return false;
        }
        if ev.key == Key::Enter {
            cb_keys(s, RemoteBotChatAction::ApprovalShortcutAllow);
        } else {
            cb_keys(s, RemoteBotChatAction::ApprovalShortcutDeny);
        }
        true
    });
    root
}

fn remote_handoff_card<S: 'static>(
    state: &RemoteBotChatViewState,
    handoff: &RemoteBotHandoff,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let taken = state.handoff_taken.contains(&handoff.wait_id);
    let in_flight = state.handoff_answer_in_flight.contains_key(&handoff.wait_id) || state.handoff_in_flight;
    let sign_in = handoff.kind == "sign_in";
    let host = handoff.open_url.as_deref().and_then(crate::chat_pane::url_host);
    let title = if sign_in {
        format!("Sign in to {} for {}", host.clone().unwrap_or_else(|| handoff.action.clone()), state.bot_name)
    } else {
        format!("Needs you: {}", handoff.action)
    };
    let take_label = if sign_in {
        if handoff.target.as_deref() == Some("computer") {
            format!("Take control of {}’s computer", state.bot_name)
        } else {
            "Take control to sign in".to_owned()
        }
    } else if let Some(host) = &host {
        format!("Take control at {host}")
    } else {
        "Take control".to_owned()
    };
    let mut actions: Vec<El> = Vec::new();
    if sign_in {
        let cb_finish = cb.clone();
        let wait = handoff.wait_id.clone();
        actions.push(button(
            "rb-handoff-finish",
            format!("Finish on {}", state.host_name),
            if taken { Variant::Transparent } else { Variant::Accent },
            Size::Small,
            in_flight,
            cb_finish,
            RemoteBotChatAction::FinishHandoffOnHost { wait_id: wait },
            p,
            t,
        ));
        if taken {
            let cb_skip = cb.clone();
            let wait = handoff.wait_id.clone();
            actions.push(button(
                "rb-handoff-skip",
                "Skip",
                Variant::Transparent,
                Size::Small,
                in_flight,
                cb_skip,
                RemoteBotChatAction::AnswerHandoff { wait_id: wait, outcome: "skipped".to_owned(), note: None },
                p,
                t,
            ));
        }
    } else if !taken {
        let cb_take = cb.clone();
        let wait = handoff.wait_id.clone();
        let url = handoff.open_url.clone();
        actions.push(
            button(
                "rb-handoff-take",
                "Take control",
                Variant::Accent,
                Size::Small,
                in_flight,
                cb_take,
                RemoteBotChatAction::TakeHandoff { wait_id: wait, url },
                p,
                t,
            )
            .label(take_label.clone()),
        );
    } else {
        if handoff.open_url.is_some() {
            let cb_open = cb.clone();
            let wait = handoff.wait_id.clone();
            let url = handoff.open_url.clone();
            actions.push(
                button(
                    "rb-handoff-open-again",
                    "Open again",
                    Variant::Transparent,
                    Size::Small,
                    in_flight,
                    cb_open,
                    RemoteBotChatAction::TakeHandoff { wait_id: wait, url },
                    p,
                    t,
                )
                .label(format!("Open again: {take_label}")),
            );
        }
        let cb_skip = cb.clone();
        let wait = handoff.wait_id.clone();
        actions.push(button(
            "rb-handoff-skip",
            "Skip",
            Variant::Transparent,
            Size::Small,
            in_flight,
            cb_skip,
            RemoteBotChatAction::AnswerHandoff { wait_id: wait, outcome: "skipped".to_owned(), note: None },
            p,
            t,
        ));
        let cb_done = cb.clone();
        let wait = handoff.wait_id.clone();
        actions.push(button(
            "rb-handoff-done",
            "I’m done",
            Variant::Accent,
            Size::Small,
            in_flight,
            cb_done,
            RemoteBotChatAction::AnswerHandoff { wait_id: wait, outcome: "done".to_owned(), note: None },
            p,
            t,
        ));
    }
    let mut children: Vec<El> = vec![styled(title.clone(), t.strong, p.text)];
    if let Some(why) = &handoff.why {
        children.push(styled(why.clone(), t.small, p.text2));
    }
    if !sign_in && handoff.takes_note {
        children.push(styled(
            format!(
                "{} reads any note you send. Enter passwords, codes and card numbers on the page, never in the chat.",
                state.bot_name
            ),
            t.small,
            p.text3,
        ));
    }
    children.push(row().gap(8.0).children(actions));
    col()
        .key("rb-handoff-card")
        .role("group")
        .label(format!("{} needs you", state.bot_name))
        .gap(4.0)
        .children(children)
}

fn remote_approval_card<S: 'static>(
    state: &RemoteBotChatViewState,
    approval: &RemoteBotApproval,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let busy = state.approving_wait.as_deref() == Some(approval.wait_id.as_str());
    let mut children: Vec<El> = vec![styled(approval.summary.clone(), t.small, p.text)];
    if !approval.can_allow {
        children.push(el().key("rb-approval-elsewhere").role("note").child(styled(
            format!("Allow it on {}.", state.host_name),
            t.small,
            p.text2,
        )));
    }
    let cb_deny = cb.clone();
    let deny = button(
        "rb-approval-deny",
        "Deny",
        Variant::Filled,
        Size::Small,
        busy,
        cb_deny,
        RemoteBotChatAction::AnswerApproval { wait_id: approval.wait_id.clone(), decision: "deny".to_owned() },
        p,
        t,
    );
    let mut buttons = row().gap(8.0).child(deny);
    if approval.can_allow {
        let cb_allow = cb.clone();
        buttons = buttons.child(button(
            "rb-approval-allow",
            "Allow once",
            Variant::Accent,
            Size::Small,
            busy,
            cb_allow,
            RemoteBotChatAction::AnswerApproval { wait_id: approval.wait_id.clone(), decision: "allow".to_owned() },
            p,
            t,
        ));
    }
    children.push(buttons);
    col().key("rb-approval-card").role("group").label(approval.summary.clone()).gap(4.0).children(children)
}

fn remote_access_card<S: 'static>(
    state: &RemoteBotChatViewState,
    acc: &BotPendingAccessRequest,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let label = crate::chat_pane_view::open_access_title(&state.bot_name, acc);
    let busy = state.access_busy.is_some();
    let mut children = vec![styled(label.clone(), t.strong, p.text)];
    if let Some(place) = &acc.place {
        children.push(styled(place.clone(), t.small, p.text3));
    }
    children.push(styled(acc.why.clone(), t.small, p.text2));
    let cb_deny = cb.clone();
    let mut buttons = row().gap(8.0).child(button(
        "rb-access-deny",
        "Deny",
        Variant::Filled,
        Size::Small,
        busy,
        cb_deny,
        RemoteBotChatAction::AnswerAccess { wait_id: acc.wait_id.clone(), choice: "not_now".to_owned() },
        p,
        t,
    ));
    if acc.choices.iter().any(|c| c == "once") {
        let cb_once = cb.clone();
        buttons = buttons.child(button(
            "rb-access-once",
            "Allow once",
            Variant::Accent,
            Size::Small,
            busy,
            cb_once,
            RemoteBotChatAction::AnswerAccess { wait_id: acc.wait_id.clone(), choice: "once".to_owned() },
            p,
            t,
        ));
    }
    children.push(buttons);
    col().key("rb-access-card").role("group").label(label).gap(4.0).children(children)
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
    let mut children = vec![
        styled(eyebrow.clone(), t.small, p.text3),
        styled("Approve this plan?".to_owned(), t.strong, p.text),
        styled(plan.title.clone(), t.small, p.text),
        styled(plan.why.clone(), t.small, p.text2),
    ];
    if let Some(err) = state.plan_errors.get(&plan.plan_id) {
        children.push(el().key("rb-plan-error").role("alert").child(styled(
            err.clone(),
            t.small,
            p.status(Tone::Red).ink,
        )));
    }
    let cb_deny = cb.clone();
    let deny = button(
        "rb-plan-deny",
        "Deny",
        Variant::Filled,
        Size::Small,
        false,
        cb_deny,
        RemoteBotChatAction::AnswerPlan { plan_id: plan.plan_id.clone(), decision: "not_now".to_owned() },
        p,
        t,
    );
    let cb_allow = cb.clone();
    let allow = button(
        "rb-plan-approve",
        "Allow once",
        Variant::Accent,
        Size::Small,
        false,
        cb_allow,
        RemoteBotChatAction::AnswerPlan { plan_id: plan.plan_id.clone(), decision: "approve".to_owned() },
        p,
        t,
    );
    children.push(row().gap(8.0).child(deny).child(allow));
    col().key("rb-plan-card").role("group").label(eyebrow).gap(4.0).children(children)
}
