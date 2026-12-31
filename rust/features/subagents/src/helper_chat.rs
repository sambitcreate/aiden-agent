//! `SubagentHelperChat`, `SubagentEscalationCard` and `ExpandedSubagentHelperChat`
//! (`renderer/components/subagent-helper-chat.tsx`, `subagent-helper-chat-expanded.tsx`): one
//! helper's own conversation (what it was asked, what it said and the steps it took), its live
//! controls (Stop / Stop all, Steer, Detach to background, Run again, the isolated worktree's diff
//! and confirmed Discard), the approval it waits on (a compact row in the side panel, the full card
//! when it fills the main pane), the main-chat waiting bar, Technical details with Copy run ID, and
//! Jump to latest. Everything the chat does goes through [`SubagentHelperChatHost`].

use aiden_markdown::{ChatMarkdown, MarkdownTheme};
use aiden_protocol::{AgentStep, AgentToolStep};
use aiden_subagents::escalation_v2::{SubagentEscalationBlockingKind, SubagentPendingEscalationView};
use aiden_subagents::wire::{
    SubagentContextModeV2, SubagentRunSnapshot, SubagentWorktreeDisposition, SubagentWorktreeSummary,
};
use aiden_theme::generated::RADII;
use aiden_transcript_core::activity_files::{actionable_file_target, actionable_produced_file_path};
use aiden_transcript_core::steps::activity_line;
use aiden_transcript_core::subagent_context_usage::{
    SubagentContextUsageV1, subagent_context_is_approaching_limit, subagent_context_usage_labels,
};
use aiden_transcript_core::subagent_helper_chat::{
    HelperProblemRun, MainChatWaitingKind, SubagentHelperBlock, SubagentHelperTone, subagent_helper_blocks,
    subagent_helper_is_active, subagent_helper_problem, subagent_helper_tone, subagent_helper_work_summary,
};
use aiden_transcript_core::subagent_transcript::{SubagentTranscriptEntry, SubagentTranscriptV1};
use aiden_transcript_core::subagent_view::{
    SubagentViewState, snapshot_fields, subagent_activity_mark, subagent_model_display, subagent_model_line,
    subagent_model_name, subagent_role_label,
};
use aiden_transcript_core::subagent_view_state::{
    SubagentRunPresentation, SubagentRunPresentationState, subagent_detachable_snapshot,
    subagent_discardable_worktree_snapshot, subagent_retryable_snapshot, subagent_steerable_snapshot,
};
use aiden_ui::activity_mark::{self, MarkProps};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::file_actions::{
    FileAction, FileActionHooks, FileActionsOffer, FileMenuUi, file_name_link, file_row,
};
use aiden_ui::pal::Tone;
use aiden_ui::{Motion, Pal, Type};
use rune::{El, Key, ScrollSpec, TextEdit, Tx, col, el, row, text, text_input};

use crate::copy::{CopyButtonHost, copy_button};
use crate::detail::{format_subagent_detail_elapsed, subagent_state_label};
use crate::panel_state::{SubagentDetailGrowthAction, subagent_detail_growth_action};

/// Which surface draws a helper chat: the Environment side panel or the main pane (expanded).
/// `MainChat` draws only question cards, above the main chat's message box (chat-pane
/// `chatSubagentEscalations`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum HelperSurface {
    Panel,
    Expanded,
    MainChat,
}

impl HelperSurface {
    fn slug(self) -> &'static str {
        match self {
            Self::Panel => "panel",
            Self::Expanded => "expanded",
            Self::MainChat => "main",
        }
    }
}

/// The element keys a surface's helper chat uses (`data-subagent-helper-*`).
pub mod keys {
    use super::HelperSurface;

    /// `<article data-subagent-helper-chat>`.
    pub fn article(surface: HelperSurface) -> String {
        format!("subagent-helper-chat-{}", surface.slug())
    }
    /// The focusable `h2` (`data-subagent-detail-heading`).
    pub fn heading(surface: HelperSurface) -> String {
        format!("subagent-helper-heading-{}", surface.slug())
    }
    /// `data-subagent-scroll-region`.
    pub fn scroll(surface: HelperSurface) -> String {
        format!("subagent-helper-scroll-{}", surface.slug())
    }
    /// `data-subagent-helper-details` (`Technical details` region).
    pub fn details(surface: HelperSurface) -> String {
        format!("subagent-helper-details-{}", surface.slug())
    }
    /// `data-subagent-helper-details-toggle`.
    pub fn details_toggle(surface: HelperSurface) -> String {
        format!("subagent-helper-details-toggle-{}", surface.slug())
    }
    /// `data-subagent-helper-context-usage`.
    pub fn context_usage(surface: HelperSurface) -> String {
        format!("subagent-helper-context-usage-{}", surface.slug())
    }
    /// `data-subagent-helper-main-waiting`.
    pub fn main_waiting(surface: HelperSurface) -> String {
        format!("subagent-helper-main-waiting-{}", surface.slug())
    }
    /// `data-subagent-helper-approval="full|compact"`.
    pub fn approval(surface: HelperSurface, full: bool) -> String {
        format!("subagent-helper-approval-{}-{}", if full { "full" } else { "compact" }, surface.slug())
    }
    /// `data-subagent-helper-refresh-error`.
    pub fn refresh_error(surface: HelperSurface) -> String {
        format!("subagent-helper-refresh-error-{}", surface.slug())
    }
    /// `data-subagent-helper-problem`.
    pub fn problem(surface: HelperSurface) -> String {
        format!("subagent-helper-problem-{}", surface.slug())
    }
    /// `data-subagent-helper-working`.
    pub fn working(surface: HelperSurface) -> String {
        format!("subagent-helper-working-{}", surface.slug())
    }
    /// `data-subagent-helper-trimmed`.
    pub fn trimmed(surface: HelperSurface) -> String {
        format!("subagent-helper-trimmed-{}", surface.slug())
    }
    /// `data-subagent-helper-expand`: the side panel's Expand (focus returns here on collapse).
    pub fn expand(surface: HelperSurface) -> String {
        format!("subagent-helper-expand-{}", surface.slug())
    }
    /// `data-subagent-helper-back`.
    pub fn back(surface: HelperSurface) -> String {
        format!("subagent-helper-back-{}", surface.slug())
    }
    /// `data-subagent-helper-close`.
    pub fn close(surface: HelperSurface) -> String {
        format!("subagent-helper-close-{}", surface.slug())
    }
    /// The Stop / Stop all button.
    pub fn stop(surface: HelperSurface) -> String {
        format!("subagent-helper-stop-{}", surface.slug())
    }
    /// `data-subagent-helper-detach`.
    pub fn detach(surface: HelperSurface) -> String {
        format!("subagent-helper-detach-{}", surface.slug())
    }
    /// `data-subagent-helper-retry`.
    pub fn retry(surface: HelperSurface) -> String {
        format!("subagent-helper-retry-{}", surface.slug())
    }
    /// `data-subagent-steer-input`.
    pub fn steer_input(surface: HelperSurface) -> String {
        format!("subagent-steer-input-{}", surface.slug())
    }
    /// `data-subagent-steer-submit`.
    pub fn steer_submit(surface: HelperSurface) -> String {
        format!("subagent-steer-submit-{}", surface.slug())
    }
    /// `data-subagent-jump-latest`.
    pub fn jump_latest(surface: HelperSurface) -> String {
        format!("subagent-helper-jump-latest-{}", surface.slug())
    }
    /// `data-subagent-worktree-card`.
    pub fn worktree(surface: HelperSurface) -> String {
        format!("subagent-worktree-card-{}", surface.slug())
    }
    /// `data-subagent-worktree-diff-toggle`.
    pub fn worktree_diff_toggle(surface: HelperSurface) -> String {
        format!("subagent-worktree-diff-toggle-{}", surface.slug())
    }
    /// `data-subagent-worktree-diff`.
    pub fn worktree_diff(surface: HelperSurface) -> String {
        format!("subagent-worktree-diff-{}", surface.slug())
    }
    /// `data-subagent-worktree-discard`.
    pub fn worktree_discard(surface: HelperSurface) -> String {
        format!("subagent-worktree-discard-{}", surface.slug())
    }
    /// `data-subagent-worktree-discard-confirm-action`.
    pub fn worktree_discard_confirm(surface: HelperSurface) -> String {
        format!("subagent-worktree-discard-confirm-{}", surface.slug())
    }
    /// The discard confirmation's Cancel.
    pub fn worktree_discard_cancel(surface: HelperSurface) -> String {
        format!("subagent-worktree-discard-cancel-{}", surface.slug())
    }
    /// `data-testid="subagent-escalation-card"`.
    pub fn escalation(surface: HelperSurface) -> String {
        format!("subagent-escalation-card-{}", surface.slug())
    }
    /// The escalation card's reply input.
    pub fn escalation_input(surface: HelperSurface) -> String {
        format!("subagent-escalation-reply-{}", surface.slug())
    }
    /// The escalation card's Reply button.
    pub fn escalation_submit(surface: HelperSurface) -> String {
        format!("subagent-escalation-submit-{}", surface.slug())
    }
    /// `data-subagent-control-error`.
    pub fn stop_error(surface: HelperSurface) -> String {
        format!("subagent-helper-stop-error-{}", surface.slug())
    }
    /// `data-subagent-action-error`.
    pub fn action_error(surface: HelperSurface) -> String {
        format!("subagent-helper-action-error-{}", surface.slug())
    }
    /// The `Follow up` button.
    pub fn follow_up(surface: HelperSurface) -> String {
        format!("subagent-helper-follow-up-{}", surface.slug())
    }
}

/// A helper action in flight (`actionBusy`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HelperAction {
    Detach,
    Retry,
    Discard,
}

/// `SubagentWorktreeDiffResult`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelperWorktreeDiff {
    pub summary: SubagentWorktreeSummary,
    pub diff: String,
    pub truncated: bool,
}

/// `SubagentDetail` / `SubagentHelperChat`'s scroll bookkeeping (`userNavigatedRef`,
/// `followGrowthRef`, `previousRef`, `awayFromLatest`).
#[derive(Debug, Clone, Default)]
pub struct ScrollFollow {
    previous: Option<(String, u64)>,
    user_navigated: bool,
    follow_growth: bool,
    away: bool,
    /// The first at-bottom report after a reset only confirms the opening position.
    awaiting_first_report: bool,
}

/// What a growth step asks the scroll viewport to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollCommand {
    Top,
    Bottom,
}

impl ScrollFollow {
    /// The layout effect on `[runId, revision]`: `reset` opens at the top (detail) or the latest
    /// message (helper chat); `follow` keeps the latest in view while the person has not moved.
    pub fn frame(&mut self, run_id: &str, revision: u64, opens_at_latest: bool) -> Option<ScrollCommand> {
        let next = (run_id.to_owned(), revision);
        let first = self.previous.is_none();
        let action = subagent_detail_growth_action(
            self.previous.as_ref().map(|(id, rev)| (id.as_str(), *rev)),
            (run_id, revision),
            self.user_navigated,
        );
        if self.previous.as_ref() == Some(&next) {
            return None;
        }
        self.previous = Some(next);
        match action {
            SubagentDetailGrowthAction::Reset => {
                self.user_navigated = false;
                self.follow_growth = opens_at_latest;
                self.away = false;
                self.awaiting_first_report = true;
                Some(if opens_at_latest { ScrollCommand::Bottom } else { ScrollCommand::Top })
            }
            _ if first => None,
            SubagentDetailGrowthAction::Follow => {
                self.follow_growth = true;
                self.away = false;
                Some(ScrollCommand::Bottom)
            }
            SubagentDetailGrowthAction::Measure => None,
        }
    }

    /// The viewport reports whether it shows its bottom (`updateScrollPosition`).
    pub fn report_at_bottom(&mut self, at_bottom: bool) -> bool {
        let before = self.away;
        if std::mem::take(&mut self.awaiting_first_report) && !self.user_navigated {
            self.away = false;
            return before;
        }
        if at_bottom {
            if self.user_navigated {
                self.user_navigated = false;
                self.follow_growth = true;
            }
            self.away = false;
        } else {
            // A viewport that leaves its bottom without a growth step was moved by the person.
            self.user_navigated = true;
            self.follow_growth = false;
            self.away = true;
        }
        before != self.away
    }

    /// `markUserNavigation`.
    pub fn mark_user_navigation(&mut self) {
        self.user_navigated = true;
        self.follow_growth = false;
    }

    /// `jumpToLatest`.
    pub fn jump_to_latest(&mut self) {
        self.user_navigated = false;
        self.follow_growth = true;
        self.away = false;
    }

    /// `awayFromLatest`: the Jump to latest button shows.
    pub fn away_from_latest(&self) -> bool {
        self.away
    }
}

/// `SubagentEscalationCard`'s local state.
#[derive(Debug, Clone, Default)]
pub struct EscalationUi {
    pub escalation_id: Option<String>,
    pub reply: TextEdit,
    pub submitting: bool,
    pub error: Option<String>,
}

/// One helper chat's local state (`useState` in `SubagentHelperChat`), reset when the run changes.
#[derive(Debug, Clone, Default)]
pub struct HelperChatUi {
    pub run_id: Option<String>,
    pub details_open: bool,
    pub steer: TextEdit,
    pub steer_busy: bool,
    pub action_busy: Option<HelperAction>,
    pub action_error: Option<String>,
    pub confirm_discard_open: bool,
    pub diff_open: bool,
    pub diff_loading: bool,
    pub diff: Option<HelperWorktreeDiff>,
    pub diff_error: Option<String>,
    pub escalation: EscalationUi,
    pub scroll: ScrollFollow,
    /// The open "Actions for …" menu of a step that names a file.
    pub file_menu: FileMenuUi,
}

impl HelperChatUi {
    /// `useEffect(..., [run.runId])`: a different helper starts from a clean slate.
    pub fn enter(&mut self, run_id: &str) {
        if self.run_id.as_deref() != Some(run_id) {
            *self = Self { run_id: Some(run_id.to_owned()), ..Self::default() };
        }
    }

    /// `onSteer` settled: the text clears on success; a failure shows under the conversation.
    pub fn steer_settled(&mut self, run_id: &str, result: Result<(), String>) {
        if self.run_id.as_deref() != Some(run_id) {
            return;
        }
        self.steer_busy = false;
        match result {
            Ok(()) => self.steer = TextEdit::new(""),
            Err(error) => self.action_error = Some(error),
        }
    }

    /// `onDetach` / `onRetry` / `onDiscardWorktree` settled.
    pub fn action_settled(&mut self, run_id: &str, result: Result<(), String>) {
        if self.run_id.as_deref() != Some(run_id) {
            return;
        }
        let action = self.action_busy.take();
        match result {
            Ok(()) => {
                if action == Some(HelperAction::Discard) {
                    self.confirm_discard_open = false;
                    self.diff_open = false;
                    self.diff = None;
                }
            }
            Err(error) => self.action_error = Some(error),
        }
    }

    /// `onReadWorktreeDiff` settled.
    pub fn diff_settled(&mut self, run_id: &str, result: Result<HelperWorktreeDiff, String>) {
        if self.run_id.as_deref() != Some(run_id) {
            return;
        }
        self.diff_loading = false;
        match result {
            Ok(diff) => self.diff = Some(diff),
            Err(error) => self.diff_error = Some(error),
        }
    }

    /// `onAnswerEscalation` settled.
    pub fn escalation_settled(&mut self, escalation_id: &str, result: Result<(), String>) {
        if self.escalation.escalation_id.as_deref() != Some(escalation_id) {
            return;
        }
        self.escalation.submitting = false;
        match result {
            Ok(()) => self.escalation.reply = TextEdit::new(""),
            Err(error) => self.escalation.error = Some(error),
        }
    }
}

/// What the helper chat needs from its owner. Every handler defaults to nothing; the matching
/// [`HelperChatHandlers`] flag says whether the owner passed it (React's optional `on*` props).
pub trait SubagentHelperChatHost: CopyButtonHost + 'static {
    fn helper_chat_ui(&self, surface: HelperSurface) -> &HelperChatUi;
    fn helper_chat_ui_mut(&mut self, surface: HelperSurface) -> &mut HelperChatUi;
    /// What steps can do with the workspace files they name (`useOptionalEnvironmentActions`).
    fn helper_file_actions(&self) -> FileActionsOffer {
        FileActionsOffer::default()
    }
    /// Open such a file, or show it in its folder (`environmentActions.openFile` / `revealFile`).
    fn helper_file_action(&mut self, _action: FileAction, _path: &str, _tx: &mut Tx) {}
    /// `onStop(run)`; the owner keeps and shows failures (`stopError`).
    fn helper_stop(&mut self, _run: SubagentRunSnapshot, _tx: &mut Tx) {}
    /// `onSteer(run, instruction)`: settle with [`HelperChatUi::steer_settled`].
    fn helper_steer(&mut self, _surface: HelperSurface, _run: SubagentRunSnapshot, _instruction: String, _tx: &mut Tx) {
    }
    /// `onDetach(run)`: settle with [`HelperChatUi::action_settled`].
    fn helper_detach(&mut self, _surface: HelperSurface, _run: SubagentRunSnapshot, _tx: &mut Tx) {}
    /// `onRetry(run)`: settle with [`HelperChatUi::action_settled`].
    fn helper_retry(&mut self, _surface: HelperSurface, _run: SubagentRunSnapshot, _tx: &mut Tx) {}
    /// `onDiscardWorktree(run)`: settle with [`HelperChatUi::action_settled`].
    fn helper_discard_worktree(&mut self, _surface: HelperSurface, _run: SubagentRunSnapshot, _tx: &mut Tx) {}
    /// `onReadWorktreeDiff(run)`: settle with [`HelperChatUi::diff_settled`].
    fn helper_read_worktree_diff(&mut self, _surface: HelperSurface, _run: SubagentRunSnapshot, _tx: &mut Tx) {}
    /// `onAnswerEscalation(escalation, reply)`: settle with [`HelperChatUi::escalation_settled`].
    fn helper_answer_escalation(
        &mut self,
        _surface: HelperSurface,
        _escalation: SubagentPendingEscalationView,
        _reply: String,
        _tx: &mut Tx,
    ) {
    }
    /// `onOpenHelper(runId)` (main chat question cards' Inspect): open that helper's chat.
    fn helper_open_from_escalation(&mut self, _run_id: &str, _tx: &mut Tx) {}
    /// `onAskRetry(text)`: the request goes into the main chat's message box, unsent.
    fn helper_ask_retry(&mut self, _text: &str, _tx: &mut Tx) {}
    /// `onExpand(opener)`: fill the main pane with this helper's chat.
    fn helper_expand(&mut self, _run_id: &str, _tx: &mut Tx) {}
    /// `onBack` (expanded only): return to the main chat.
    fn helper_back(&mut self, _tx: &mut Tx) {}
    /// `onClose` (side panel only): close the panel.
    fn helper_close(&mut self, _tx: &mut Tx) {}
    /// `onReturnToMain`: return to the main chat and focus what waits there.
    fn helper_return_to_main(&mut self, _kind: MainChatWaitingKind, _tx: &mut Tx) {}
    /// `onFocusMainApproval` (side panel only): focus the main chat's approval card.
    fn helper_focus_main_approval(&mut self, _tx: &mut Tx) {}
    /// `onRetryRefresh`.
    fn helper_retry_refresh(&mut self, _run_id: &str, _tx: &mut Tx) {}
}

/// Which optional handlers the owner passed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HelperChatHandlers {
    pub stop: bool,
    pub steer: bool,
    pub detach: bool,
    pub retry: bool,
    pub discard_worktree: bool,
    pub read_worktree_diff: bool,
    pub answer_escalation: bool,
    pub ask_retry: bool,
    pub expand: bool,
    pub back: bool,
    pub close: bool,
    pub return_to_main: bool,
    pub focus_main_approval: bool,
    pub retry_refresh: bool,
}

impl HelperChatHandlers {
    /// Everything the desktop passes.
    pub const ALL: Self = Self {
        stop: true,
        steer: true,
        detach: true,
        retry: true,
        discard_worktree: true,
        read_worktree_diff: true,
        answer_escalation: true,
        ask_retry: true,
        expand: true,
        back: true,
        close: true,
        return_to_main: true,
        focus_main_approval: true,
        retry_refresh: true,
    };
}

/// `SubagentHelperChatApproval`: the pending approval this helper waits on.
pub struct HelperChatApprovalProps {
    /// The approval's one-line summary (`prompt.summary`).
    pub summary: String,
    /// Requests the main chat shows before this one.
    pub ahead: usize,
    /// The full `ChatApprovalCard`, drawn by the owner (expanded only).
    pub card: Option<El>,
}

/// `SubagentHelperChatProps`.
pub struct SubagentHelperChatProps<'a> {
    pub surface: HelperSurface,
    pub run: &'a SubagentRunSnapshot,
    pub transcript: &'a SubagentTranscriptV1,
    pub presentation: Option<&'a SubagentRunPresentation>,
    pub approval: Option<HelperChatApprovalProps>,
    pub stop_pending: bool,
    pub stop_error: Option<&'a str>,
    pub pending_escalation: Option<&'a SubagentPendingEscalationView>,
    pub expanded: bool,
    pub waiting_on_main: Option<MainChatWaitingKind>,
    pub has_active_helpers: bool,
    pub refresh_error: Option<&'a str>,
    pub context_usage: Option<SubagentContextUsageV1>,
    pub now_ms: i64,
    pub reduced_motion: bool,
    pub handlers: HelperChatHandlers,
    pub markdown: Option<&'a MarkdownTheme>,
    /// `chat-content-column` while expanded: the main chat's column width (`--chat-content-max-width`,
    /// none for the Full chat width). The side panel keeps its `max-w-2xl` column.
    pub column_max_width: Option<f32>,
}

/// `MAIN_CHAT_WAITING_TEXT`.
pub fn main_chat_waiting_text(kind: MainChatWaitingKind) -> &'static str {
    kind.message()
}

/// `subagentHelperCompactApprovalText(ahead)`.
pub fn subagent_helper_compact_approval_text(ahead: usize) -> String {
    if ahead == 0 {
        return "Needs your approval in the main chat.".to_owned();
    }
    format!(
        "Needs your approval in the main chat, after {ahead} other {}.",
        if ahead == 1 { "request" } else { "requests" }
    )
}

/// `shownState`: a helper whose question is shown inside this chat reads "Waiting on you".
fn shown_state(state: SubagentViewState, waiting_on_approval: bool) -> SubagentViewState {
    if waiting_on_approval && subagent_helper_is_active(state) { SubagentViewState::NeedsAttention } else { state }
}

fn status_word(state: SubagentViewState, presentation: Option<&SubagentRunPresentation>) -> String {
    match presentation {
        Some(p) if p.state == SubagentRunPresentationState::Stopping => p.label.clone(),
        _ => subagent_state_label(state).to_owned(),
    }
}

/// `SUBAGENT_HELPER_TONE_DOT[tone]`.
fn tone_dot(tone: SubagentHelperTone, p: &Pal) -> El {
    let dot = el().size(8.0, 8.0).mt(8.0).radius(RADII.pill).a11y_hidden();
    match tone {
        SubagentHelperTone::Queued => dot.border(1.5, p.text2),
        SubagentHelperTone::Running => dot.fill(p.status(Tone::Accent).ink),
        SubagentHelperTone::Waiting => dot.fill(p.status(Tone::Warning).ink),
        SubagentHelperTone::Done => dot.fill(p.status(Tone::Green).ink),
        SubagentHelperTone::Failed => dot.fill(p.status(Tone::Red).ink),
        SubagentHelperTone::Stopped => dot.fill(p.text3),
    }
}

/// `Callout` (`rounded-card bg-well p-3`, or a status surface).
fn callout(key: String, tone: Option<Tone>, p: &Pal) -> El {
    let fill = tone.map_or(p.well, |tone| p.status(tone).surface);
    col().key(key).w_full().padding(12.0).gap(4.0).radius(RADII.card).fill(fill)
}

/// A compact row `Callout` (`flex-row items-center justify-between gap-3 px-3 py-2`).
fn bar_callout(key: String, tone: Tone, p: &Pal) -> El {
    row()
        .key(key)
        .w_full()
        .items_center()
        .justify_between()
        .gap(12.0)
        .px(12.0)
        .py(8.0)
        .radius(RADII.card)
        .fill(p.status(tone).surface)
}

fn ui<H: SubagentHelperChatHost>(host: &H, surface: HelperSurface, run_id: &str) -> HelperChatUi {
    let ui = host.helper_chat_ui(surface);
    if ui.run_id.as_deref() == Some(run_id) { ui.clone() } else { HelperChatUi::default() }
}

fn ui_mut<'h, H: SubagentHelperChatHost>(
    host: &'h mut H,
    surface: HelperSurface,
    run_id: &str,
) -> &'h mut HelperChatUi {
    let ui = host.helper_chat_ui_mut(surface);
    ui.enter(run_id);
    ui
}

fn steer_edit_panel<H: SubagentHelperChatHost>(h: &mut H) -> &mut TextEdit {
    &mut h.helper_chat_ui_mut(HelperSurface::Panel).steer
}

fn steer_edit_expanded<H: SubagentHelperChatHost>(h: &mut H) -> &mut TextEdit {
    &mut h.helper_chat_ui_mut(HelperSurface::Expanded).steer
}

fn escalation_edit_main<H: SubagentHelperChatHost>(h: &mut H) -> &mut TextEdit {
    &mut h.helper_chat_ui_mut(HelperSurface::MainChat).escalation.reply
}

fn escalation_edit_panel<H: SubagentHelperChatHost>(h: &mut H) -> &mut TextEdit {
    &mut h.helper_chat_ui_mut(HelperSurface::Panel).escalation.reply
}

fn escalation_edit_expanded<H: SubagentHelperChatHost>(h: &mut H) -> &mut TextEdit {
    &mut h.helper_chat_ui_mut(HelperSurface::Expanded).escalation.reply
}

/// `invokeSteer`: trims, refuses an empty or busy send, then hands it to the owner.
fn submit_steer<H: SubagentHelperChatHost>(
    host: &mut H,
    surface: HelperSurface,
    run: &SubagentRunSnapshot,
    tx: &mut Tx,
) {
    let run_id = snapshot_fields(run).run_id.to_owned();
    let ui = ui_mut(host, surface, &run_id);
    let trimmed = ui.steer.text.trim().to_owned();
    if ui.steer_busy || trimmed.is_empty() {
        return;
    }
    ui.steer_busy = true;
    ui.action_error = None;
    host.helper_steer(surface, run.clone(), trimmed, tx);
}

/// `submitReply`.
fn submit_escalation<H: SubagentHelperChatHost>(
    host: &mut H,
    surface: HelperSurface,
    escalation: &SubagentPendingEscalationView,
    raw: &str,
    tx: &mut Tx,
) {
    let trimmed = raw.trim().to_owned();
    let ui = host.helper_chat_ui_mut(surface);
    if ui.escalation.escalation_id.as_deref() != Some(escalation.escalation_id.as_str()) {
        ui.escalation =
            EscalationUi { escalation_id: Some(escalation.escalation_id.clone()), ..EscalationUi::default() };
    }
    if trimmed.is_empty() || ui.escalation.submitting {
        return;
    }
    ui.escalation.submitting = true;
    ui.escalation.error = None;
    host.helper_answer_escalation(surface, escalation.clone(), trimmed, tx);
}

/// `<SubagentEscalationCard />`: the helper's question, quick-choice replies and a free-form
/// reply, kept apart from tool approvals.
pub fn subagent_escalation_card<H: SubagentHelperChatHost>(
    host: &H,
    surface: HelperSurface,
    escalation: &SubagentPendingEscalationView,
    show_helper_label: bool,
    p: &Pal,
    t: &Type,
) -> El {
    // The main chat lists every waiting question, so its keys name the question.
    let scoped = |key: String| match surface {
        HelperSurface::MainChat => format!("{key}-{}", escalation.escalation_id),
        HelperSurface::Panel | HelperSurface::Expanded => key,
    };
    let card_key = scoped(keys::escalation(surface));
    let input_key = scoped(keys::escalation_input(surface));
    let submit_key = scoped(keys::escalation_submit(surface));
    let stored = &host.helper_chat_ui(surface).escalation;
    let local = if stored.escalation_id.as_deref() == Some(escalation.escalation_id.as_str()) {
        stored.clone()
    } else {
        EscalationUi::default()
    };
    let helper_name =
        if escalation.label.trim().is_empty() { "Helper".to_owned() } else { escalation.label.trim().to_owned() };
    let decision = escalation.kind == SubagentEscalationBlockingKind::NeedDecision;
    let heading = match (decision, show_helper_label) {
        (true, true) => format!("{helper_name} needs a decision"),
        (true, false) => "Helper needs a decision".to_owned(),
        (false, true) => format!("{helper_name} has a question"),
        (false, false) => "Helper has a question".to_owned(),
    };
    let warning = p.status(Tone::Warning);
    let mut card = col()
        .key(card_key.clone())
        .role("region")
        .label(heading.clone())
        .w_full()
        .padding(12.0)
        .gap(10.0)
        .radius(RADII.card)
        .fill(p.well);
    let heading_block =
        col()
            .min_w(0.0)
            .grow(1.0)
            .gap(4.0)
            .child(
                row()
                    .items_center()
                    .flex_wrap()
                    .gap(6.0)
                    .child(el().px(6.0).py(2.0).radius(RADII.control).fill(warning.surface).child(
                        text(if decision { "Decision needed" } else { "Question" }).font(t.mini).color(warning.ink),
                    ))
                    .child(text(heading).font(t.small_strong).color(p.text)),
            )
            .child(text(&escalation.summary).font(t.small).color(p.text).wrap());
    let mut header = row().w_full().items_start().justify_between().gap(8.0).child(heading_block);
    // `showHelperLabel && onOpenHelper`: Inspect opens the helper's own chat.
    if show_helper_label {
        let run_id = escalation.run_id.clone();
        header = header.child(
            Button::<H>::new(format!("{card_key}-inspect"), "Inspect")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .on_press(move |h: &mut H, tx| h.helper_open_from_escalation(&run_id, tx))
                .build(p, t),
        );
    }
    card = card.child(header);
    if let Some(options) = escalation.options.as_ref().filter(|o| !o.is_empty()) {
        let mut group = row().role("group").label("Suggested replies").flex_wrap().gap(6.0);
        for (i, option) in options.iter().enumerate() {
            let target = escalation.clone();
            let reply = option.clone();
            group = group.child(
                Button::<H>::new(format!("{card_key}-option-{i}"), option.clone())
                    .variant(Variant::Muted)
                    .size(Size::Small)
                    .disabled(local.submitting)
                    .on_press(move |h: &mut H, tx| submit_escalation(h, surface, &target, &reply, tx))
                    .build(p, t),
            );
        }
        card = card.child(group);
    }
    let access = match surface {
        HelperSurface::Panel => escalation_edit_panel::<H> as fn(&mut H) -> &mut TextEdit,
        HelperSurface::Expanded => escalation_edit_expanded::<H>,
        HelperSurface::MainChat => escalation_edit_main::<H>,
    };
    let submit_target = escalation.clone();
    let enter_target = escalation.clone();
    let input = text_input(&local.reply, t.small)
        .key(input_key)
        .label(format!("Reply to {helper_name}"))
        .single_line()
        .placeholder("Reply to this helper...".to_owned(), p.text3)
        .caret(p.text, p.list_selection)
        .color(p.text)
        .grow(1.0)
        .on_edit(move |h: &mut H| {
            let id = enter_target.escalation_id.clone();
            let ui = h.helper_chat_ui_mut(surface);
            if ui.escalation.escalation_id.as_deref() != Some(id.as_str()) {
                ui.escalation = EscalationUi { escalation_id: Some(id), ..EscalationUi::default() };
            }
            ui.escalation.error = None;
            access(h)
        })
        .on_submit(move |h: &mut H, tx: &mut Tx| {
            let raw = h.helper_chat_ui(surface).escalation.reply.text.clone();
            submit_escalation(h, surface, &submit_target, &raw, tx);
        });
    let reply_target = escalation.clone();
    card = card.child(
        row()
            .w_full()
            .items_center()
            .gap(6.0)
            .child(
                row()
                    .h(32.0)
                    .grow(1.0)
                    .min_w(0.0)
                    .items_center()
                    .px(10.0)
                    .radius(RADII.control)
                    .border(1.0, p.separator)
                    .fill(p.input)
                    .opacity(if local.submitting { 0.5 } else { 1.0 })
                    .child(input),
            )
            .child(
                Button::<H>::new(submit_key, if local.submitting { "Sending…" } else { "Reply" })
                    .aria_label("Reply")
                    .variant(Variant::Accent)
                    .size(Size::Small)
                    .icon(&aiden_icons::lucide::SEND)
                    .icon_size(14.0)
                    .disabled(local.submitting || local.reply.text.trim().is_empty())
                    .on_press(move |h: &mut H, tx| {
                        let raw = h.helper_chat_ui(surface).escalation.reply.text.clone();
                        submit_escalation(h, surface, &reply_target, &raw, tx);
                    })
                    .build(p, t),
            ),
    );
    if let Some(error) = &local.error {
        card = card.child(text(error).role("alert").font(t.small).color(p.status(Tone::Red).ink).wrap());
    }
    card
}

/// How the step rows of one surface reach its owner.
fn file_hooks<H: SubagentHelperChatHost>(surface: HelperSurface) -> FileActionHooks<H> {
    FileActionHooks {
        menu: match surface {
            HelperSurface::Panel => |h| &mut h.helper_chat_ui_mut(HelperSurface::Panel).file_menu,
            HelperSurface::Expanded => |h| &mut h.helper_chat_ui_mut(HelperSurface::Expanded).file_menu,
            HelperSurface::MainChat => |h| &mut h.helper_chat_ui_mut(HelperSurface::MainChat).file_menu,
        },
        run: |h, action, path, tx| h.helper_file_action(action, path, tx),
    }
}

/// One step of a helper's message: what it did and to what. A file it names opens, as in the
/// main chat's activity list.
fn helper_step<H: SubagentHelperChatHost>(
    host: &H,
    key: &str,
    step: &AgentStep,
    tool: &AgentToolStep,
    surface: HelperSurface,
    markdown: &MarkdownTheme,
) -> El {
    let (p, t) = (&markdown.pal, &markdown.ty);
    let target = tool.target.as_deref().filter(|target| !target.is_empty());
    let line = match target {
        Some(target) => format!("{} {target}", tool.label),
        None => tool.label.to_string(),
    };
    let named = line.len() - target.map_or(0, str::len)..line.len();
    let shown = text(line).font(t.small).color(p.text2).truncate();
    let offer = host.helper_file_actions();
    let target_path = actionable_file_target(step, &activity_line(step, false));
    let path = actionable_produced_file_path(step).or_else(|| target_path.clone());
    let Some(path) = path.filter(|_| offer.any()) else {
        return row().key(key.to_owned()).items_center().gap(6.0).child(shown);
    };
    let hooks = file_hooks::<H>(surface);
    let shown = match target_path {
        Some(target) if offer.open => file_name_link(shown, named, &target, hooks, p),
        _ => shown,
    };
    let motion = Motion::new(markdown.reduced_motion);
    file_row(key, shown, &path, offer, &host.helper_chat_ui(surface).file_menu, hooks, &motion, p, t)
}

/// A helper message's steps and text (`HelperMessage`): one row per tool step, then the reply.
fn helper_message<H: SubagentHelperChatHost>(
    host: &H,
    run_id: &str,
    index: usize,
    entry: &SubagentTranscriptEntry,
    surface: HelperSurface,
    markdown: &MarkdownTheme,
) -> El {
    let SubagentTranscriptEntry::Message { text: body, steps, .. } = entry else { return col() };
    let mut message =
        col().key(format!("subagent-helper-message-{}-{index}", surface.slug())).w_full().min_w(0.0).gap(8.0);
    let tools: Vec<_> = steps
        .iter()
        .filter_map(|step| match step {
            AgentStep::Tool(tool) => Some((step, tool)),
            AgentStep::Thinking(_) => None,
        })
        .collect();
    if !tools.is_empty() {
        let mut feed = col().role("list").label("Steps").gap(4.0);
        for (si, (step, tool)) in tools.iter().enumerate() {
            let key = format!("subagent-helper-step-{}-{index}-{si}", surface.slug());
            feed = feed.child(helper_step(host, &key, step, tool, surface, markdown).role("listitem"));
        }
        message = message.child(feed);
    }
    if !body.trim().is_empty() {
        message = message.child(
            ChatMarkdown::<H>::new(format!("subagent-helper-md-{run_id}-{}-{index}", surface.slug()), body)
                .build(markdown),
        );
    }
    message
}

/// `<SubagentHelperChat />`.
#[allow(clippy::too_many_lines, reason = "mirrors the React component one to one")]
pub fn subagent_helper_chat<H: SubagentHelperChatHost>(
    host: &H,
    props: SubagentHelperChatProps<'_>,
    p: &Pal,
    t: &Type,
) -> El {
    let surface = props.surface;
    let run = props.run;
    let f = snapshot_fields(run);
    let run_id = f.run_id.to_owned();
    let local = ui(host, surface, &run_id);
    let state = shown_state(f.state, props.approval.is_some() || props.pending_escalation.is_some());
    let tone = subagent_helper_tone(state);
    let active = subagent_helper_is_active(f.state);
    let status = status_word(state, props.presentation);
    let role = subagent_role_label(Some(f.role));
    let ended_at = f.finished_at.unwrap_or(props.now_ms);
    let model_display = subagent_model_display(run);
    let model_line = subagent_model_line(run);
    let model_name = subagent_model_name(f.model_id);
    let summary = subagent_helper_work_summary(Some(props.transcript));
    let blocks = subagent_helper_blocks(props.transcript);
    let problem = subagent_helper_problem(&HelperProblemRun::from_snapshot(run), &summary, props.transcript.trimmed);
    let h = props.handlers;
    let can_stop = f.version == 2 && active && h.stop;
    let can_steer = h.steer && subagent_steerable_snapshot(Some(run));
    let can_detach = h.detach && subagent_detachable_snapshot(Some(run));
    let can_retry = h.retry && subagent_retryable_snapshot(Some(run));
    let worktree_summary = match run {
        SubagentRunSnapshot::V2(v2) => v2.worktree_summary.as_ref(),
        SubagentRunSnapshot::V1(_) => None,
    };
    let can_discard = h.discard_worktree && subagent_discardable_worktree_snapshot(Some(run));
    let can_view_diff = h.read_worktree_diff
        && worktree_summary.is_some_and(|w| {
            !matches!(w.disposition, SubagentWorktreeDisposition::Cleaned | SubagentWorktreeDisposition::Discarded)
        });
    let stop_text = if props.has_active_helpers { "Stop all" } else { "Stop" };
    let working = props.approval.is_none()
        && matches!(f.state, SubagentViewState::Running | SubagentViewState::Queued | SubagentViewState::Starting);
    let fallback_theme;
    let markdown = match props.markdown {
        Some(theme) => theme,
        None => {
            fallback_theme =
                MarkdownTheme::fallback(if p.dark { aiden_theme::Scheme::Dark } else { aiden_theme::Scheme::Light });
            &fallback_theme
        }
    };
    let (column_px, expanded) = (16.0, props.expanded);

    // ── Header ──
    let toggle_id = run_id.clone();
    let details_toggle = Button::<H>::new(keys::details_toggle(surface), "Technical details")
        .aria_label("Technical details")
        .variant(Variant::Transparent)
        .size(Size::Small)
        .icon(&aiden_icons::lucide::ELLIPSIS)
        .icon_only()
        .expanded(local.details_open)
        .reduced(props.reduced_motion)
        .on_press(move |host: &mut H, tx| {
            let ui = ui_mut(host, surface, &toggle_id);
            ui.details_open = !ui.details_open;
            if ui.details_open {
                // Opened details sit at the top: bring them into view and focus them.
                ui.scroll.mark_user_navigation();
                tx.scroll_into_view(keys::details(surface));
                tx.focus(keys::details(surface), tx.focus_visible());
            }
        })
        .build(p, t);
    let details_toggle =
        if local.details_open { details_toggle.controls(keys::details(surface)) } else { details_toggle };
    let status_line = format!(
        "{}{status} · {}",
        role.map(|r| format!("{r} · ")).unwrap_or_default(),
        format_subagent_detail_elapsed(f.started_at, ended_at)
    );
    let header = row()
        .w_full()
        .min_w(0.0)
        .items_start()
        .gap(10.0)
        .px(column_px)
        .pt(12.0)
        .pb(8.0)
        .child(tone_dot(tone, p))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(
                    text(f.label)
                        .key(keys::heading(surface))
                        .role("heading")
                        .level(2)
                        .focusable(true)
                        .tab_index(-1)
                        .font(t.strong)
                        .color(p.text)
                        .wrap(),
                )
                .child(text(status_line).mt(2.0).font(t.small).color(p.text2).wrap()),
        )
        .child(details_toggle);

    let mut article =
        col().key(keys::article(surface)).role("article").label(f.label).w_full().h_full().min_h(0.0).child(
            match (expanded, props.column_max_width) {
                (true, Some(width)) => header.max_w(width).self_center(),
                _ => header,
            },
        );

    // ── Main chat waiting bar ──
    if let Some(kind) = props.waiting_on_main.filter(|_| h.return_to_main) {
        article = article.child(
            el().w_full().px(column_px).pb(8.0).child(
                bar_callout(keys::main_waiting(surface), Tone::Warning, p)
                    .role("note")
                    .child(
                        text(main_chat_waiting_text(kind))
                            .min_w(0.0)
                            .font(t.small)
                            .color(p.status(Tone::Warning).ink)
                            .wrap(),
                    )
                    .child(
                        Button::<H>::new(format!("{}-action", keys::main_waiting(surface)), kind.action_label())
                            .variant(Variant::Transparent)
                            .size(Size::Small)
                            .on_press(move |h: &mut H, tx| h.helper_return_to_main(kind, tx))
                            .build(p, t),
                    ),
            ),
        );
    }

    // ── Scrolling conversation ──
    let mut body = col().w_full().gap(16.0).px(column_px);
    body = match (expanded, props.column_max_width) {
        (false, _) => body.max_w(672.0),
        (true, Some(width)) => body.max_w(width),
        (true, None) => body,
    };
    if local.details_open {
        let label = |s: &str| text(s.to_owned()).font(t.small).color(p.text3);
        let value = |s: String| text(s).font(t.small).color(p.text2).wrap();
        let mut dl = col().gap(4.0);
        let pair = |dt: El, dd: El| {
            row().w_full().min_w(0.0).items_center().gap(12.0).child(el().w(112.0).child(dt)).child(dd)
        };
        let context_text = match run {
            SubagentRunSnapshot::V2(v2) if v2.context == SubagentContextModeV2::Fork => {
                "Started with this chat's context"
            }
            _ => "Started fresh",
        };
        dl = dl.child(pair(label("Context"), value(context_text.to_owned())));
        if let Some(usage) = props.context_usage {
            let labels = subagent_context_usage_labels(usage);
            let ink = if subagent_context_is_approaching_limit(usage) { p.support[2].fill } else { p.text2 };
            dl = dl.child(pair(
                label("Context window"),
                text(format!("{} ({})", labels.amount, labels.percent))
                    .key(keys::context_usage(surface))
                    .font(t.small)
                    .color(ink),
            ));
        }
        dl = dl
            .child(pair(label("Turns"), value(f.turns.to_string())))
            .child(pair(label("Tokens"), value(group_thousands(f.tokens))))
            .child(pair(label("Model"), value(model_name)));
        if let Some(selection) = model_display.selection {
            dl = dl.child(pair(label("Model choice"), value(selection.to_owned())));
        }
        dl = dl
            .child(pair(
                label("Model ID"),
                row()
                    .min_w(0.0)
                    .items_center()
                    .gap(4.0)
                    .child(text(&model_display.model).font(t.code).color(p.text2).truncate())
                    .child(copy_button(
                        host,
                        &format!("subagent-helper-copy-model-{}", surface.slug()),
                        &model_display.model,
                        "Copy model ID",
                        p,
                    )),
            ))
            .child(pair(
                label("Run ID"),
                row()
                    .min_w(0.0)
                    .items_center()
                    .gap(4.0)
                    .child(text(f.run_id).font(t.code).color(p.text2).truncate())
                    .child(copy_button(
                        host,
                        &format!("subagent-helper-copy-run-{}", surface.slug()),
                        f.run_id,
                        "Copy run ID",
                        p,
                    )),
            ));
        body = body.child(
            col()
                .key(keys::details(surface))
                .role("region")
                .label("Technical details")
                .focusable(true)
                .tab_index(-1)
                .w_full()
                .px(12.0)
                .py(10.0)
                .radius(RADII.card)
                .fill(p.well)
                .child(dl),
        );
    }

    if props.refresh_error.is_some() {
        let mut refresh = callout(keys::refresh_error(surface), None, p).role("note").child(
            text("Couldn't load the latest steps. What's shown may be out of date.")
                .font(t.small)
                .color(p.text2)
                .wrap(),
        );
        if h.retry_refresh {
            let rid = run_id.clone();
            refresh = refresh.child(
                row().mt(8.0).child(
                    Button::<H>::new(format!("subagent-helper-refresh-retry-{}", surface.slug()), "Try again")
                        .variant(Variant::Muted)
                        .size(Size::Small)
                        .on_press(move |h: &mut H, tx| h.helper_retry_refresh(&rid, tx))
                        .build(p, t),
                ),
            );
        }
        body = body.child(refresh);
    }

    if props.transcript.trimmed {
        body = body.child(row().w_full().justify_center().child(
            text("Earlier steps aren't shown to save space.").key(keys::trimmed(surface)).font(t.small).color(p.text3),
        ));
    }

    for block in &blocks {
        match block {
            SubagentHelperBlock::Task { key, text: task } => {
                body = body.child(
                    row().key(format!("subagent-helper-{key}-{}", surface.slug())).w_full().justify_end().child(
                        col()
                            .max_w(665.6)
                            .min_w(0.0)
                            .shrink()
                            .radius(RADII.dialog)
                            .fill(p.control)
                            .px(16.0)
                            .py(10.0)
                            .child(text(task).font(t.regular).color(p.text).wrap()),
                    ),
                );
            }
            SubagentHelperBlock::Message { index, entry, .. } => {
                body = body.child(helper_message(host, &run_id, *index, entry, surface, markdown));
            }
        }
    }

    if working {
        #[allow(clippy::cast_precision_loss)]
        let seconds = props.now_ms as f64 / 1000.0;
        let mark = subagent_activity_mark(f.state, Some(f.role), f.activity);
        body = body.child(
            row()
                .key(keys::working(surface))
                .h(24.0)
                .items_center()
                .gap(8.0)
                .child(activity_mark::view(
                    MarkProps { mark: crate::panel::ui_mark(mark), size: 20.0, active: true, level: None },
                    p.text,
                    props.reduced_motion,
                    seconds,
                ))
                .child(
                    text(if f.state == SubagentViewState::Running { "Working…" } else { "Starting…" })
                        .font(t.small)
                        .color(p.text2)
                        .truncate(),
                ),
        );
    }

    if let Some(approval) = props.approval {
        if expanded {
            let mut full = col().key(keys::approval(surface, true)).w_full();
            if let Some(card) = approval.card {
                full = full.child(card);
            } else {
                full = full.child(text(approval.summary.clone()).font(t.small).color(p.text).wrap());
            }
            body = body.child(full);
        } else {
            let mut compact = bar_callout(keys::approval(surface, false), Tone::Warning, p).child(
                text(subagent_helper_compact_approval_text(approval.ahead))
                    .min_w(0.0)
                    .font(t.small)
                    .color(p.status(Tone::Warning).ink)
                    .wrap(),
            );
            if h.focus_main_approval {
                compact = compact.child(
                    Button::<H>::new(
                        format!("{}-action", keys::approval(surface, false)),
                        if approval.ahead > 0 { "Go to main chat" } else { "Go to approval" },
                    )
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .on_press(|h: &mut H, tx| h.helper_focus_main_approval(tx))
                    .build(p, t),
                );
            }
            body = body.child(compact);
        }
    }

    if let Some(escalation) = props.pending_escalation.filter(|_| h.answer_escalation) {
        body = body.child(subagent_escalation_card(host, surface, escalation, false, p, t));
    }

    if let Some(problem) = &problem {
        let tone = (problem.tone == SubagentHelperTone::Failed).then_some(Tone::Red);
        let mut note = callout(keys::problem(surface), tone, p)
            .role("note")
            .child(text(&problem.text).font(t.small).color(p.text2).wrap());
        if h.ask_retry {
            let retry_text = problem.retry_text.clone();
            note = note.child(
                row().mt(8.0).child(
                    Button::<H>::new(format!("{}-ask-retry", keys::problem(surface)), "Ask the main chat to retry")
                        .variant(Variant::Muted)
                        .size(Size::Small)
                        .on_press(move |h: &mut H, tx| h.helper_ask_retry(&retry_text, tx))
                        .build(p, t),
                ),
            );
        }
        body = body.child(note);
    }

    if let Some(summary) = worktree_summary {
        body = body.child(worktree_card::<H>(surface, run, summary, &local, (can_view_diff, can_discard), p, t));
    }

    if f.finished_at.is_some() && h.ask_retry {
        let follow_up = format!("Follow up with {} ({}): ", f.label, f.run_id);
        body = body.child(
            Button::<H>::new(keys::follow_up(surface), "Follow up")
                .variant(Variant::Muted)
                .size(Size::Small)
                .on_press(move |h: &mut H, tx| h.helper_ask_retry(&follow_up, tx))
                .build(p, t),
        );
    }

    if let Some(error) = props.stop_error {
        body = body.child(
            callout(keys::stop_error(surface), Some(Tone::Red), p).role("note").child(
                text(format!("Couldn't stop this helper. {error} Try again if it's still running."))
                    .font(t.small)
                    .color(p.text2)
                    .wrap(),
            ),
        );
    }
    if let Some(error) = &local.action_error {
        body = body.child(
            callout(keys::action_error(surface), Some(Tone::Red), p)
                .role("note")
                .child(text(error).font(t.small).color(p.text2).wrap()),
        );
    }

    let scroll_id = run_id.clone();
    let scroll = col()
        .key(keys::scroll(surface))
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .pt(8.0)
        .pb(24.0)
        .items_center()
        .scroll(ScrollSpec::stick_bottom())
        .on_at_bottom_if(move |h: &mut H, at: bool| ui_mut(h, surface, &scroll_id).scroll.report_at_bottom(at))
        .child(body);
    let mut conversation = col().w_full().grow(1.0).min_h(0.0).child(scroll);
    if local.scroll.away_from_latest() {
        let jump_id = run_id.clone();
        conversation = conversation.child(
            Button::<H>::new(keys::jump_latest(surface), "Jump to latest")
                .variant(Variant::Glass)
                .size(Size::Small)
                .icon(&aiden_icons::lucide::ARROW_DOWN_TO_LINE)
                .icon_size(14.0)
                .reduced(props.reduced_motion)
                .on_press(move |h: &mut H, tx| {
                    ui_mut(h, surface, &jump_id).scroll.jump_to_latest();
                    tx.scroll_to_bottom(keys::scroll(surface));
                })
                .build(p, t)
                .pin(None, Some(12.0), Some(12.0), None),
        );
    }
    article = article.child(conversation);

    // ── Steer bar ──
    if can_steer {
        let access = match surface {
            HelperSurface::Panel | HelperSurface::MainChat => steer_edit_panel::<H> as fn(&mut H) -> &mut TextEdit,
            HelperSurface::Expanded => steer_edit_expanded::<H>,
        };
        let submit_run = run.clone();
        let enter_run = run.clone();
        let edit_id = run_id.clone();
        let input = text_input(&local.steer, t.small)
            .key(keys::steer_input(surface))
            .label(format!("Steer {}", f.label))
            .single_line()
            .placeholder(format!("Steer {}…", f.label), p.text3)
            .caret(p.text, p.list_selection)
            .color(p.text)
            .grow(1.0)
            .on_edit(move |h: &mut H| {
                ui_mut(h, surface, &edit_id);
                access(h)
            })
            .on_submit(move |h: &mut H, tx: &mut Tx| submit_steer(h, surface, &enter_run, tx));
        let busy = local.steer_busy;
        article = article.child(
            row()
                .key(format!("subagent-steer-bar-{}", surface.slug()))
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(8.0)
                .px(column_px)
                .py(8.0)
                .border_sides([1.0, 0.0, 0.0, 0.0], p.separator)
                .child(
                    row()
                        .h(32.0)
                        .grow(1.0)
                        .min_w(0.0)
                        .items_center()
                        .px(10.0)
                        .radius(RADII.control)
                        .fill(p.control)
                        .opacity(if busy { 0.5 } else { 1.0 })
                        .child(input),
                )
                .child(
                    Button::<H>::new(keys::steer_submit(surface), if busy { "Sending…" } else { "Steer" })
                        .aria_label(format!("Send guidance to {}", f.label))
                        .variant(Variant::Muted)
                        .size(Size::Small)
                        .icon(&aiden_icons::lucide::SEND)
                        .icon_size(12.0)
                        .disabled(busy || local.steer.text.trim().is_empty())
                        .on_press(move |h: &mut H, tx| submit_steer(h, surface, &submit_run, tx))
                        .build(p, t)
                        .busy(busy),
                ),
        );
    }

    // ── Footer ──
    let mut actions_row = row().w_full().min_w(0.0).items_center().flex_wrap().gap(8.0);
    if surface == HelperSurface::Expanded {
        actions_row = actions_row.child(
            text(&model_line).grow(1.0).min_w(0.0).font(t.small).color(p.text2).truncate().help(model_line.clone()),
        );
    }
    let mut footer = actions_row;
    if can_detach {
        let target = run.clone();
        let busy = local.action_busy == Some(HelperAction::Detach);
        footer = footer.child(
            Button::<H>::new(keys::detach(surface), if busy { "Detaching…" } else { "Detach to background" })
                .aria_label(format!("Detach {} to background", f.label))
                .variant(Variant::Muted)
                .size(Size::Small)
                .icon(&aiden_icons::lucide::ARROW_UP_RIGHT)
                .icon_size(14.0)
                .disabled(local.action_busy.is_some() || props.stop_pending)
                .on_press(move |h: &mut H, tx| {
                    let rid = snapshot_fields(&target).run_id.to_owned();
                    let ui = ui_mut(h, surface, &rid);
                    if ui.action_busy.is_some() {
                        return;
                    }
                    ui.action_busy = Some(HelperAction::Detach);
                    ui.action_error = None;
                    h.helper_detach(surface, target.clone(), tx);
                })
                .build(p, t)
                .busy(busy),
        );
    }
    if can_retry {
        let target = run.clone();
        let busy = local.action_busy == Some(HelperAction::Retry);
        footer = footer.child(
            Button::<H>::new(keys::retry(surface), if busy { "Starting…" } else { "Run again" })
                .aria_label(format!("Run {} again", f.label))
                .variant(Variant::Muted)
                .size(Size::Small)
                .icon(&aiden_icons::lucide::ROTATE_CCW)
                .icon_size(14.0)
                .disabled(local.action_busy.is_some())
                .on_press(move |h: &mut H, tx| {
                    let rid = snapshot_fields(&target).run_id.to_owned();
                    let ui = ui_mut(h, surface, &rid);
                    if ui.action_busy.is_some() {
                        return;
                    }
                    ui.action_busy = Some(HelperAction::Retry);
                    ui.action_error = None;
                    h.helper_retry(surface, target.clone(), tx);
                })
                .build(p, t)
                .busy(busy),
        );
    }
    if can_stop {
        let target = run.clone();
        let pending = props.stop_pending;
        footer = footer.child(
            Button::<H>::new(keys::stop(surface), if pending { "Stopping…" } else { stop_text })
                .aria_label(if pending { format!("Stopping {}", f.label) } else { format!("{stop_text} {}", f.label) })
                .variant(Variant::Muted)
                .size(Size::Small)
                .icon(&aiden_icons::lucide::SQUARE)
                .icon_size(12.0)
                .disabled(pending)
                .on_press(move |h: &mut H, tx| {
                    if !pending {
                        h.helper_stop(target.clone(), tx);
                    }
                })
                .build(p, t)
                .busy(pending),
        );
    }
    if !expanded && h.expand {
        let rid = run_id.clone();
        let rid_key = run_id.clone();
        footer = footer.child(
            Button::<H>::new(keys::expand(surface), "Expand")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .icon(&aiden_icons::lucide::MAXIMIZE_2)
                .icon_size(14.0)
                .on_press(move |h: &mut H, tx| h.helper_expand(&rid, tx))
                .build(p, t)
                // A native `<button>` activates on Enter.
                .on_key(move |h: &mut H, ev: &rune::KeyEvent, tx: &mut Tx| {
                    let activate = ev.key == rune::Key::Enter;
                    if activate {
                        h.helper_expand(&rid_key, tx);
                    }
                    activate
                }),
        );
    }
    if expanded && h.back {
        footer = footer.child(
            Button::<H>::new(keys::back(surface), "Back to main chat")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .icon(&aiden_icons::lucide::ARROW_LEFT)
                .icon_size(14.0)
                .on_press(|h: &mut H, tx| h.helper_back(tx))
                .build(p, t)
                .shortcut_hint("Escape")
                .help("Back to main chat (Esc)"),
        );
    }
    if !expanded && h.close {
        footer = footer.child(
            Button::<H>::new(keys::close(surface), "Close")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .icon(&aiden_icons::lucide::X)
                .icon_size(14.0)
                .on_press(|h: &mut H, tx| h.helper_close(tx))
                .build(p, t),
        );
    }
    let footer_bar = if surface == HelperSurface::Expanded {
        footer
            .key(format!("subagent-helper-bar-{}", surface.slug()))
            .px(column_px)
            .py(8.0)
            .border_sides([1.0, 0.0, 0.0, 0.0], p.separator)
    } else {
        col()
            .key(format!("subagent-helper-bar-{}", surface.slug()))
            .w_full()
            .min_w(0.0)
            .gap(4.0)
            .px(column_px)
            .py(8.0)
            .border_sides([1.0, 0.0, 0.0, 0.0], p.separator)
            .child(
                text(&model_line).w_full().min_w(0.0).font(t.small).color(p.text2).truncate().help(model_line.clone()),
            )
            .child(footer)
    };
    article = article.child(footer_bar);

    if expanded && h.back {
        article = article.on_key(|h: &mut H, ev: &rune::KeyEvent, tx: &mut Tx| {
            if ev.key == Key::Escape {
                h.helper_back(tx);
                true
            } else {
                false
            }
        });
    }
    article
}

/// The isolated worktree card (`data-subagent-worktree-card`).
fn worktree_card<H: SubagentHelperChatHost>(
    surface: HelperSurface,
    run: &SubagentRunSnapshot,
    summary: &SubagentWorktreeSummary,
    local: &HelperChatUi,
    (can_view_diff, can_discard): (bool, bool),
    p: &Pal,
    t: &Type,
) -> El {
    let disposition = match summary.disposition {
        SubagentWorktreeDisposition::RetainedDirty => "Uncommitted changes",
        SubagentWorktreeDisposition::RetainedCommits => "Committed changes",
        SubagentWorktreeDisposition::Discarded => "Discarded",
        SubagentWorktreeDisposition::Cleaned => "Cleaned up",
        SubagentWorktreeDisposition::Active => "Active",
    };
    let mut card = col()
        .key(keys::worktree(surface))
        .role("region")
        .label("Isolated worktree")
        .w_full()
        .gap(8.0)
        .px(12.0)
        .py(10.0)
        .radius(RADII.card)
        .fill(p.well)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(8.0)
                .child(rune::icon(&aiden_icons::lucide::GIT_BRANCH, 14.0).color(p.text2).a11y_hidden())
                .child(text(&summary.branch).min_w(0.0).font(t.code).color(p.text).truncate())
                .child(
                    el().px(8.0)
                        .py(2.0)
                        .radius(RADII.pill)
                        .fill(p.control)
                        .child(text(disposition).font(t.mini).color(p.text2)),
                ),
        );
    if let Some(stat) = &summary.stat_line {
        card = card.child(text(stat).font(t.mini).color(p.text2));
    }
    if !summary.changed_files.is_empty() {
        let mut list = col().role("list").gap(2.0);
        for path in summary.changed_files.iter().take(8) {
            list = list.child(text(path).role("listitem").font(t.mini).color(p.text3).truncate());
        }
        if summary.changed_file_count > 8 {
            list = list.child(
                text(format!("+{} more files", summary.changed_file_count - 8))
                    .role("listitem")
                    .font(t.mini)
                    .color(p.text3),
            );
        }
        card = card.child(list);
    }
    let run_id = snapshot_fields(run).run_id.to_owned();
    if can_view_diff || (can_discard && !local.confirm_discard_open) {
        let mut actions = row().flex_wrap().items_center().gap(6.0).pt(2.0);
        if can_view_diff {
            let target = run.clone();
            actions = actions.child(
                Button::<H>::new(
                    keys::worktree_diff_toggle(surface),
                    if local.diff_open { "Hide diff" } else { "View diff" },
                )
                .variant(Variant::Muted)
                .size(Size::Small)
                .expanded(local.diff_open)
                .on_press(move |h: &mut H, tx| {
                    let rid = snapshot_fields(&target).run_id.to_owned();
                    let ui = ui_mut(h, surface, &rid);
                    if ui.diff_open {
                        ui.diff_open = false;
                        return;
                    }
                    ui.diff_open = true;
                    if ui.diff.is_some() || ui.diff_loading {
                        return;
                    }
                    ui.diff_loading = true;
                    ui.diff_error = None;
                    h.helper_read_worktree_diff(surface, target.clone(), tx);
                })
                .build(p, t),
            );
        }
        if can_discard && !local.confirm_discard_open {
            let rid = run_id.clone();
            actions = actions.child(
                Button::<H>::new(keys::worktree_discard(surface), "Discard worktree")
                    .variant(Variant::Muted)
                    .size(Size::Small)
                    .icon(&aiden_icons::lucide::TRASH_2)
                    .icon_size(14.0)
                    .disabled(local.action_busy.is_some())
                    .on_press(move |h: &mut H, _tx| ui_mut(h, surface, &rid).confirm_discard_open = true)
                    .build(p, t),
            );
        }
        card = card.child(actions);
    }
    if local.confirm_discard_open && can_discard {
        let discarding = local.action_busy == Some(HelperAction::Discard);
        let target = run.clone();
        let rid = run_id.clone();
        card = card.child(
            col()
                .key(format!("subagent-worktree-discard-confirm-box-{}", surface.slug()))
                .w_full()
                .gap(8.0)
                .px(12.0)
                .py(8.0)
                .radius(RADII.control)
                .fill(p.popover)
                .child(
                    text("Discard this worktree and permanently delete its uncommitted changes?")
                        .font(t.small)
                        .color(p.text2)
                        .wrap(),
                )
                .child(
                    row()
                        .flex_wrap()
                        .gap(6.0)
                        .child(
                            Button::<H>::new(
                                keys::worktree_discard_confirm(surface),
                                if discarding { "Discarding…" } else { "Confirm discard" },
                            )
                            .variant(Variant::Muted)
                            .size(Size::Small)
                            .tint(p.status(Tone::Red).ink)
                            .disabled(discarding)
                            .on_press(move |h: &mut H, tx| {
                                let id = snapshot_fields(&target).run_id.to_owned();
                                let ui = ui_mut(h, surface, &id);
                                if ui.action_busy.is_some() {
                                    return;
                                }
                                ui.action_busy = Some(HelperAction::Discard);
                                ui.action_error = None;
                                h.helper_discard_worktree(surface, target.clone(), tx);
                            })
                            .build(p, t)
                            .busy(discarding),
                        )
                        .child(
                            Button::<H>::new(keys::worktree_discard_cancel(surface), "Cancel")
                                .variant(Variant::Transparent)
                                .size(Size::Small)
                                .disabled(discarding)
                                .on_press(move |h: &mut H, _tx| ui_mut(h, surface, &rid).confirm_discard_open = false)
                                .build(p, t),
                        ),
                ),
        );
    }
    if local.diff_open {
        let inner = if local.diff_loading {
            text("Loading diff…").font(t.mini).color(p.text3)
        } else if let Some(error) = &local.diff_error {
            text(error).font(t.mini).color(p.status(Tone::Red).ink).wrap()
        } else if let Some(diff) = local.diff.as_ref().filter(|d| !d.diff.trim().is_empty()) {
            col().max_h(240.0).scroll_xy().child(text(&diff.diff).font(t.code).color(p.text2).nowrap())
        } else {
            text("No unstaged or committed diff lines to display.").font(t.mini).color(p.text3)
        };
        card = card.child(
            col()
                .key(keys::worktree_diff(surface))
                .w_full()
                .padding(10.0)
                .radius(RADII.control)
                .fill(p.popover)
                .child(inner),
        );
    }
    card
}

/// `toLocaleString()` for a token count (en-US grouping).
fn group_thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// What `ExpandedSubagentHelperChat` derives from the helper-chat store for the helper that fills
/// the main pane.
#[derive(Debug, Clone)]
pub struct ExpandedHelperChatModel {
    pub run: SubagentRunSnapshot,
    pub transcript: SubagentTranscriptV1,
    /// This helper's own pending approvals, in order (`ownPrompts`); the first is shown in full.
    pub own_approvals: Vec<aiden_transcript_core::subagent_helper_chat::HelperChatApproval>,
    /// `deciding`: the first own approval is being answered.
    pub deciding: bool,
    /// `mainChatWaitingFor(...)`: what the main chat waits on that this chat cannot answer.
    pub waiting_on_main: Option<MainChatWaitingKind>,
    /// `subagentHelperTranscriptRefetchReason(run, merged, Boolean(live))`.
    pub refetch_reason: Option<String>,
    /// `subagentHelperHasActiveHelpers(run.runId, views)`.
    pub has_active_helpers: bool,
}

/// `ExpandedHelperChatView`'s derivations; `None` when no helper is expanded, its run is gone or
/// it has no conversation yet (the view then closes).
pub fn expanded_helper_chat_model(
    state: &aiden_transcript_core::subagent_helper_chat::SubagentHelperChatState,
    views: &[aiden_transcript_core::subagent_view::SubagentRunView],
) -> Option<ExpandedHelperChatModel> {
    use aiden_transcript_core::subagent_helper_chat::{
        SubagentHelperPeer, main_chat_waiting_for, subagent_helper_approvals_for, subagent_helper_chat_transcript,
        subagent_helper_has_active_helpers, subagent_helper_transcript_refetch_reason,
    };
    let run_id = state.expanded_run_id.as_deref()?;
    let run = views.iter().find(|view| view.run_id == run_id)?.snapshot.clone()?;
    let f = snapshot_fields(&run);
    let merged = subagent_helper_chat_transcript(state, run_id);
    let refetch_reason =
        subagent_helper_transcript_refetch_reason(f.state, f.revision, &merged, state.live.contains_key(run_id));
    let transcript = merged.transcript?;
    let helpers: Vec<SubagentHelperPeer> =
        views.iter().filter_map(|view| view.snapshot.as_ref().map(SubagentHelperPeer::from_snapshot)).collect();
    let own_approvals: Vec<_> =
        subagent_helper_approvals_for(&SubagentHelperPeer::from_snapshot(&run), &state.approvals, &helpers)
            .into_iter()
            .cloned()
            .collect();
    let own_ids: std::collections::BTreeSet<String> = own_approvals.iter().map(|a| a.approval_id.clone()).collect();
    let ids: Vec<&str> = state.approvals.iter().map(|a| a.approval_id.as_str()).collect();
    let waiting_on_main = main_chat_waiting_for(&ids, state.question_pending, &own_ids);
    let deciding = own_approvals
        .first()
        .is_some_and(|first| state.deciding_approval_id.as_deref() == Some(first.approval_id.as_str()));
    let flat: Vec<(bool, Option<&SubagentRunSnapshot>)> =
        views.iter().map(|view| (view.terminal, view.snapshot.as_ref())).collect();
    let has_active_helpers = subagent_helper_has_active_helpers(run_id, &flat);
    Some(ExpandedHelperChatModel {
        transcript,
        own_approvals,
        deciding,
        waiting_on_main,
        refetch_reason,
        has_active_helpers,
        run,
    })
}
