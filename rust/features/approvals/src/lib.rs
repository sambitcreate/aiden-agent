//! Approval card, answered line and approval shortcuts; `ApprovalsHost`.
//!
//! Tier 2 Rune feature crate (docs/plans/rust-rune-port-plan.md, section 2.2; transcript.md
//! "Approval card dock"). The card's strings and previews come from `aiden-approvals`
//! (`card_model`) and `aiden-shared` (`tool_approval_preview`, `tool_approval_scope`); the keys
//! from `aiden-composer-core::keys` (D21: taken as input, never re-derived here). Saving an
//! "Allow in this workspace" rule is the host's job (D22).
//!
//! The reply is an explicit state machine ([`ReplyMachine`]): a decision is sent once, the card
//! stays disabled ("Sending…") until the host settles it, and a new approval starts fresh.

#![forbid(unsafe_code)]

mod card;
pub mod computer_use_access;
pub mod fake;
pub mod form_fill;
pub mod hook_proposal;
pub mod repeat_nudge;
mod reply;
pub mod schedule;
pub mod subagent;

use std::cell::Cell;
use std::collections::{BTreeSet, VecDeque};

use aiden_approvals::card_model::{ApprovalCardSource, CardPreview, CommandReading};
use aiden_composer_core::keys::ShortcutTarget;
use aiden_kernel::{AppEnv, AppFeedback, AppOverlays};
use aiden_shared::tool_approval_preview::ToolApprovalPreview;
use aiden_shared::tool_approval_scope::{ToolApprovalScope, rememberable_approval_scopes};

pub use aiden_approvals::card_model::ApprovalStatus;
pub use card::{
    APPROVAL_ARRIVAL_MS, CARD_KEY, answer_with_key, approval_keys, approval_meta, approval_status_text,
    approval_status_text_with_live, remember_scope_hint, reveal, status_line, view, view_with,
};
pub use computer_use_access::{
    COMPUTER_USE_ALWAYS_ALLOW_HINT, COMPUTER_USE_RESTART_NOTE, ComputerUseHostKind, ComputerUseReadinessState,
    computer_use_access_card, computer_use_continue_callout, computer_use_permission_checklist,
    is_computer_use_access_approval_details,
};
pub use form_fill::{
    FormFillApprovalRow, FormFillApprovalState, FormFillBatchDetails, FormFillSkippedRow, form_fill_allow_label,
    form_fill_approval_view, inspect_form_fill_approval,
};
pub use reply::{ApprovalReply, Decision, ReplyMachine, ReplyState};

/// One pending approval as the card shows it (`ApprovalPrompt`, the fields v0.1 reads).
#[derive(Debug, Clone, PartialEq)]
pub struct PendingApproval {
    /// `approvalId`.
    pub approval_id: String,
    /// The tool asking.
    pub tool_name: String,
    /// The tool's one-line summary.
    pub summary: String,
    /// The exact command or file change, when the tool has one.
    pub preview: Option<ToolApprovalPreview>,
    /// Scopes the gate offers (`once`, `chat`, `always`, `workspace`).
    pub scopes: Vec<ToolApprovalScope>,
    /// `canAllow`: false when this view may only deny.
    pub can_allow: bool,
    /// The model's plain-words reading of a command and Aiden's own tags.
    pub reading: Option<CommandReading>,
    /// Another device that may allow it ("Allow it on {device}.").
    pub allow_elsewhere: Option<String>,
    /// Quiet notes under the meta line.
    pub notes: Vec<String>,
    /// Structured details for specialized approval cards (e.g. `model-classification`).
    pub details: Option<aiden_json::Value>,
    /// Auto would hand this call to the judge instead of asking (`autoWouldJudge`); false for a
    /// paired host's card, which answers to that host's mode.
    pub auto_would_judge: bool,
}

impl PendingApproval {
    /// A plain approval with no preview, scopes or notes.
    pub fn new(approval_id: &str, tool_name: &str, summary: &str) -> Self {
        Self {
            approval_id: approval_id.to_owned(),
            tool_name: tool_name.to_owned(),
            summary: summary.to_owned(),
            preview: None,
            scopes: Vec::new(),
            can_allow: true,
            reading: None,
            allow_elsewhere: None,
            notes: Vec::new(),
            details: None,
            auto_would_judge: false,
        }
    }

    /// The card-model view of this approval (`ApprovalCardSource`).
    pub fn source(&self) -> ApprovalCardSource {
        ApprovalCardSource {
            tool_name: self.tool_name.clone(),
            summary: self.summary.clone(),
            preview: self.preview.as_ref().map(|preview| match preview {
                ToolApprovalPreview::Command { command } => {
                    CardPreview::Command { command: command.as_str().to_owned() }
                }
                ToolApprovalPreview::File { path, .. } => CardPreview::File { path: path.as_str().to_owned() },
            }),
        }
    }

    /// The broader-than-once scopes the Allow menu offers, in canonical order.
    pub fn remember_scopes(&self) -> Vec<ToolApprovalScope> {
        let offered: Vec<aiden_json::Value> = self.scopes.iter().map(|s| aiden_json::Value::from(s.as_str())).collect();
        rememberable_approval_scopes(Some(offered.as_slice()), self.can_allow)
    }
}

/// How long an answered approval status line stays before leaving (`APPROVAL_STATUS_LINE_MS` in
/// `renderer/lib/use-approval-status-line.ts`).
pub const APPROVAL_STATUS_LINE_MS: i64 = 4_000;

/// Per-card choices that a new approval resets ("starts with fresh choices").
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CardUi {
    /// The approval these choices belong to.
    pub approval_id: String,
    /// The card was drawn since this approval took its place, so a shortcut is meant for it.
    pub(crate) drawn: Cell<bool>,
    /// The command well shows the exact command instead of the plain words.
    pub show_command: bool,
    /// The well was flipped by the person (only then does it animate).
    pub flipped: bool,
    /// The "More ways to allow" menu is open.
    pub menu_open: bool,
    /// The menu row under the pointer or keys.
    pub menu_highlight: Option<usize>,
    /// "Go to approval" tint, until this host time (ms).
    pub arrival_until_ms: Option<i64>,
    /// Answered status line expiry, until this host time (ms).
    pub answered_until_ms: Option<i64>,
    /// The actions row is at least `@md` (448 px) wide, so the shortcut hints fit.
    pub actions_wide: bool,
    /// Classifier approval: State disclosure expanded.
    pub show_classifier_state: bool,
    /// Classifier approval: Questions disclosure expanded.
    pub show_classifier_questions: bool,
    /// Form Fill approval: row order indices deselected by the user.
    pub form_fill_excluded: BTreeSet<usize>,
}

/// How the `always` scope reads here; a Bot's always is its own allow list, not the workspace's
/// (`alwaysOption` prop in `chat-approval-card.tsx`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlwaysOption {
    /// Menu item label (e.g. `"Always allow for Ada"`).
    pub label: String,
    /// Quiet hint line under the label (`"Ada won’t ask again for this. Undo in Settings → Approvals."`
    /// in `bot-approvals.tsx`).
    pub hint: String,
}

/// Live app-control guard on the pending approval card and its menu (`data-live-guard`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ApprovalLiveGuard(pub &'static str);

/// The nearest `data-live-guard` value on a hit-tested approval element or its ancestors.
pub fn picked_live_guard(picked: &rune::Picked) -> Option<&'static str> {
    picked.data::<ApprovalLiveGuard>().map(|g| g.0)
}

/// How Aiden Live is handling the pending approval (`liveVoice` prop in `chat-approval-card.tsx`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveVoiceApprovalMode {
    /// Live is listening for a spoken `"allow"` or `"deny"`.
    Voice,
    /// This approval cannot be answered by voice; the user must tap.
    Tap,
}

/// Everything the approvals feature keeps for one chat footer.
#[derive(Debug, Clone, PartialEq)]
pub struct ApprovalsState {
    /// The approval on the card.
    pub pending: Option<PendingApproval>,
    /// The approvals behind it, oldest first (helpers that work side by side each ask).
    pub waiting: VecDeque<PendingApproval>,
    /// How many approvals wait (the card shows "1 of N").
    pub pending_count: usize,
    /// Who is waiting ("Aiden", or a Bot's name).
    pub requester: String,
    /// Custom label and hint for the `always` scope (a Bot's own allow list).
    pub always_option: Option<AlwaysOption>,
    /// When Aiden Live is on this approval, whether the user should speak or tap.
    pub live_voice: Option<LiveVoiceApprovalMode>,
    /// The card takes ⌘↩ / ⌘⌫ (only the card in the focused chat does).
    pub keyboard_shortcuts: bool,
    /// The reply machine.
    pub reply: ReplyMachine,
    /// The answered line left where the card was.
    pub answered: Option<ApprovalStatus>,
    /// Per-card choices.
    pub ui: CardUi,
}

impl Default for ApprovalsState {
    fn default() -> Self {
        Self {
            pending: None,
            waiting: VecDeque::new(),
            pending_count: 0,
            requester: "Aiden".to_owned(),
            always_option: None,
            live_voice: None,
            keyboard_shortcuts: true,
            reply: ReplyMachine::default(),
            answered: None,
            ui: CardUi::default(),
        }
    }
}

impl ApprovalsState {
    /// Shows `pending` (the head of `count` waiting approvals). Another approval than the one on
    /// the card starts with fresh choices and a fresh reply.
    pub fn present(&mut self, pending: PendingApproval, count: usize) {
        if self.ui.approval_id != pending.approval_id {
            self.ui = CardUi { approval_id: pending.approval_id.clone(), ..CardUi::default() };
            self.reply.present(&pending.approval_id);
        }
        self.answered = None;
        self.ui.answered_until_ms = None;
        self.pending_count = count.max(1);
        self.pending = Some(pending);
    }

    /// Shows `pending`, or lines it up behind the card already waiting (`approvals` in
    /// `chat-pane.tsx`: the first one is on the card).
    pub fn enqueue(&mut self, pending: PendingApproval) {
        if self.pending.as_ref().is_none_or(|shown| shown.approval_id == pending.approval_id) {
            self.present(pending, 1 + self.waiting.len());
            return;
        }
        match self.waiting.iter_mut().find(|waiting| waiting.approval_id == pending.approval_id) {
            Some(waiting) => *waiting = pending,
            None => self.waiting.push_back(pending),
        }
        self.pending_count = 1 + self.waiting.len();
    }

    /// Every waiting approval, the one on the card first.
    pub fn all(&self) -> impl Iterator<Item = &PendingApproval> {
        self.pending.iter().chain(&self.waiting)
    }

    /// Whether `approval_id` is on the card or behind it.
    #[must_use]
    pub fn waits_for(&self, approval_id: &str) -> bool {
        self.all().any(|pending| pending.approval_id == approval_id)
    }

    /// Drops the waiting approvals `keep` refuses.
    pub fn keep_waiting(&mut self, mut keep: impl FnMut(&PendingApproval) -> bool) {
        let shown = self.pending.take().filter(|pending| keep(pending));
        self.waiting.retain(|pending| keep(pending));
        self.pending = shown;
        if self.pending.is_none() {
            self.show_next();
        } else {
            self.pending_count = 1 + self.waiting.len();
        }
    }

    /// Puts the next waiting approval on the card. `false` when none waits.
    fn show_next(&mut self) -> bool {
        self.pending = None;
        self.pending_count = 0;
        let Some(next) = self.waiting.pop_front() else { return false };
        self.present(next, 1 + self.waiting.len());
        true
    }

    /// Takes `approval_id` out of the line behind the card.
    fn drop_waiting(&mut self, approval_id: &str) {
        let before = self.waiting.len();
        self.waiting.retain(|pending| pending.approval_id != approval_id);
        if self.waiting.len() != before {
            self.pending_count = 1 + self.waiting.len();
        }
    }

    /// The host settled the reply: success collapses the card to its answered line; failure
    /// keeps the card with the error and lets the person try again.
    pub fn settle(&mut self, approval_id: &str, result: Result<(), String>) {
        if self.pending.as_ref().is_some_and(|shown| shown.approval_id != approval_id) {
            if result.is_ok() {
                self.drop_waiting(approval_id);
            }
            return;
        }
        if let Some(status) = self.reply.settle(approval_id, result) {
            self.ui.menu_open = false;
            if self.show_next() {
                return;
            }
            self.answered = Some(status);
            self.ui.answered_until_ms = None;
        }
    }

    /// The approval went away unanswered (withdrawn, or the run ended).
    pub fn withdraw(&mut self, approval_id: &str) {
        if self.pending.as_ref().is_some_and(|p| p.approval_id == approval_id) {
            if self.show_next() {
                return;
            }
            self.reply.present("");
            self.answered = Some(ApprovalStatus::Stale);
            self.ui.answered_until_ms = None;
        } else {
            self.drop_waiting(approval_id);
        }
    }

    /// The approval is no longer on this computer, and the person was told so: it goes without an
    /// answered line, and the next one that waits takes the card.
    pub fn drop_unavailable(&mut self, approval_id: &str) {
        if self.pending.as_ref().is_none_or(|shown| shown.approval_id != approval_id) {
            self.drop_waiting(approval_id);
        } else if !self.show_next() {
            self.ui.menu_open = false;
            self.reply.present("");
        }
    }

    /// Clears any answered status line immediately (e.g. when changing chats). A card that comes back
    /// takes its shortcuts once it is drawn again.
    pub fn clear_answered(&mut self) {
        self.answered = None;
        self.ui.answered_until_ms = None;
        self.ui.drawn.set(false);
    }

    /// Clears expired arrival tint and answered status lines; returns the soonest remaining ms
    /// when either is still showing, for the shell's poll to wake again.
    pub fn tick(&mut self, now_ms: i64) -> Option<i64> {
        let arrival_left = match self.ui.arrival_until_ms {
            Some(until) if until > now_ms => Some(until - now_ms),
            Some(_) => {
                self.ui.arrival_until_ms = None;
                None
            }
            None => None,
        };
        let answered_left = if self.answered.is_some() {
            match self.ui.answered_until_ms {
                Some(until) if until > now_ms => Some(until - now_ms),
                Some(_) => {
                    self.answered = None;
                    self.ui.answered_until_ms = None;
                    None
                }
                None => {
                    self.ui.answered_until_ms = Some(now_ms.saturating_add(APPROVAL_STATUS_LINE_MS));
                    Some(APPROVAL_STATUS_LINE_MS)
                }
            }
        } else {
            self.ui.answered_until_ms = None;
            None
        };
        match (arrival_left, answered_left) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) | (None, Some(a)) => Some(a),
            (None, None) => None,
        }
    }
}

/// What the approvals feature needs from the app.
pub trait ApprovalsHost: AppEnv + AppFeedback + AppOverlays {
    /// The applied appearance (theme, accent, contrast, font sizes). `None` draws the built-in
    /// fallback palette at 14 pt (tests and goldens).
    fn appearance(&self) -> Option<&aiden_theme::AppliedAppearance> {
        None
    }
    /// The feature's state.
    fn approvals(&self) -> &ApprovalsState;
    /// The feature's state, mutably.
    fn approvals_mut(&mut self) -> &mut ApprovalsState;
    /// Sends a reply to the gate. The host answers later through [`ApprovalsState::settle`]; an
    /// "Allow in this workspace" rule is saved by the host (D22).
    fn send_decision(&mut self, reply: &ApprovalReply);
    /// Sends a Form Fill approval reply with the user's deselected row order indices.
    fn send_form_fill_decision(&mut self, reply: &ApprovalReply, _excluded_orders: &[usize]) {
        self.send_decision(reply);
    }
    /// Whether this chat's Computer Use runs on this Mac (`Local`) or a remote host (`Remote`).
    fn computer_use_host_kind(&self) -> ComputerUseHostKind {
        ComputerUseHostKind::Local
    }
    /// Live local Computer Use readiness for the access approval card and Continue callout.
    fn computer_use_readiness(&self) -> ComputerUseReadinessState {
        ComputerUseReadinessState::Checking
    }
    /// Whether a manual readiness re-check is currently in flight.
    fn computer_use_checking(&self) -> bool {
        false
    }
    /// Re-check local Computer Use readiness ("Check again").
    fn computer_use_check_again(&mut self) {}
    /// Whether an "Open System Settings" permission request is in flight.
    fn computer_use_requesting_permissions(&self) -> bool {
        false
    }
    /// Last error from "Open System Settings", if any.
    fn computer_use_permission_request_error(&self) -> Option<&str> {
        None
    }
    /// Trigger macOS permission prompts / System Settings ("Open System Settings").
    fn computer_use_request_permissions(&mut self) {}
    /// Optional reason why the approval card cannot currently be answered.
    fn approval_disabled_reason(&self) -> Option<&str> {
        None
    }
    /// Whether Aiden Live is currently on this approval (`"voice"` or `"tap"`).
    /// Defaults to `self.approvals().live_voice`.
    fn approval_live_voice(&self) -> Option<LiveVoiceApprovalMode> {
        self.approvals().live_voice
    }
    /// How many times the person has allowed this kind of action here, when the card should offer
    /// Auto (`useWorkspaceRepeatNudge`).
    fn approval_repeat_nudge(&self) -> Option<u32> {
        None
    }
    /// Saves Auto as this computer's approval mode ("Switch to Auto"). Answers no card.
    fn switch_to_auto(&mut self) {}
    /// Copies text to the clipboard.
    fn copy_text(&mut self, text: &str, tx: &mut rune::Tx) {
        tx.copy(text.to_owned());
    }
    /// What the focused element is (`focused` is the key of the element that had focus).
    fn shortcut_target(&self, focused: Option<&str>) -> ShortcutTarget;
    /// The message boxes' current contents (text, or a marker for a staged attachment).
    fn message_drafts(&self) -> Vec<String>;
    /// The window's height in points, when known. Under 560 pt the card drops its icon tile
    /// (`@media (max-height: 560px)`) so the question and buttons keep the room.
    fn window_height(&self) -> Option<f32> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answered_status_line_expires_after_approval_status_line_ms() {
        let mut state = ApprovalsState::default();
        state.present(PendingApproval::new("a1", "write_file", "Write file"), 1);
        assert!(state.reply.decide("a1", Decision::Allow, None).is_some());
        state.settle("a1", Ok(()));
        assert_eq!(state.answered, Some(ApprovalStatus::Allow { scope: None, workspace_always: false }));

        // First tick arms the 4s window (renderer/lib/use-approval-status-line.ts).
        assert_eq!(state.tick(10_000), Some(APPROVAL_STATUS_LINE_MS));
        assert!(state.answered.is_some());

        // Still visible just before expiry.
        assert_eq!(state.tick(13_999), Some(1));
        assert!(state.answered.is_some());

        // Clears at expiry.
        assert_eq!(state.tick(14_000), None);
        assert_eq!(state.answered, None);
        assert_eq!(state.ui.answered_until_ms, None);
    }

    #[test]
    fn withdrawn_status_line_expires_and_returns_soonest_timer() {
        let mut state = ApprovalsState::default();
        state.present(PendingApproval::new("a2", "run_command", "Run tests"), 1);
        state.ui.arrival_until_ms = Some(11_000);
        state.withdraw("a2");
        assert_eq!(state.answered, Some(ApprovalStatus::Stale));

        // Arrival expires sooner (1000 ms) than the 4000 ms answered status line.
        assert_eq!(state.tick(10_000), Some(1_000));
        assert_eq!(state.tick(11_000), Some(3_000));
        assert_eq!(state.ui.arrival_until_ms, None);
        assert_eq!(state.answered, Some(ApprovalStatus::Stale));

        assert_eq!(state.tick(14_000), None);
        assert_eq!(state.answered, None);
    }

    #[test]
    fn approvals_asked_side_by_side_are_answered_one_after_the_other() {
        let on_card = |state: &ApprovalsState| state.pending.as_ref().map(|p| p.approval_id.clone());
        let mut state = ApprovalsState::default();
        for id in ["a1", "a2", "a3", "a4"] {
            state.enqueue(PendingApproval::new(id, "run_command", "Run it"));
        }
        assert_eq!((on_card(&state).as_deref(), state.pending_count), (Some("a1"), 4));

        // One behind the card goes away on its own.
        state.withdraw("a3");
        assert_eq!((on_card(&state).as_deref(), state.pending_count), (Some("a1"), 3));

        // The answered card makes room for the next one, which starts with no answer.
        assert!(state.reply.decide("a1", Decision::Allow, None).is_some());
        state.settle("a1", Ok(()));
        assert_eq!((on_card(&state).as_deref(), state.pending_count), (Some("a2"), 2));
        assert!(!state.reply.is_deciding());
        assert_eq!(state.answered, None);
        state.withdraw("a1");
        assert_eq!(on_card(&state).as_deref(), Some("a2"), "the settled card's withdrawal takes nothing else away");

        // Leaving the chat keeps only what still can be answered.
        state.keep_waiting(|pending| pending.approval_id == "a4");
        assert_eq!((on_card(&state).as_deref(), state.pending_count), (Some("a4"), 1));
        state.withdraw("a4");
        assert_eq!((on_card(&state), state.answered), (None, Some(ApprovalStatus::Stale)));
    }

    #[test]
    fn a_card_that_can_no_longer_be_answered_makes_room_for_the_next() {
        let on_card = |state: &ApprovalsState| state.pending.as_ref().map(|p| p.approval_id.clone());
        let mut state = ApprovalsState::default();
        for id in ["a1", "a2", "a3"] {
            state.enqueue(PendingApproval::new(id, "run_command", "Run it"));
        }
        assert!(state.reply.decide("a1", Decision::Allow, None).is_some());
        state.drop_unavailable("a1");
        assert_eq!((on_card(&state).as_deref(), state.pending_count), (Some("a2"), 2));
        assert!(state.reply.decide("a2", Decision::Allow, None).is_some(), "the next card can be answered");

        // One behind the card goes without touching the card.
        state.drop_unavailable("a3");
        assert_eq!((on_card(&state).as_deref(), state.pending_count), (Some("a2"), 1));
        state.drop_unavailable("a2");
        assert_eq!((on_card(&state), state.pending_count), (None, 0));
    }

    #[test]
    fn clear_answered_drops_status_line_and_timer() {
        let mut state = ApprovalsState::default();
        state.present(PendingApproval::new("a3", "write_file", "Write file"), 1);
        assert!(state.reply.decide("a3", Decision::Allow, None).is_some());
        state.settle("a3", Ok(()));
        assert_eq!(state.tick(10_000), Some(APPROVAL_STATUS_LINE_MS));

        state.clear_answered();
        assert_eq!(state.answered, None);
        assert_eq!(state.ui.answered_until_ms, None);
        assert_eq!(state.tick(10_500), None);
    }
}
