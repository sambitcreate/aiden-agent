//! Rune view for the local Bot chat pane (`renderer/main/bots/bot-chat-pane.tsx`): the centred
//! conversation, the notices at its end, and the message box under it.

mod asks;
pub(crate) mod cards;
mod composer;
pub(crate) mod rows;

use std::collections::HashMap;
use std::rc::Rc;

use aiden_bots::application_service::BotStartProblem;
use aiden_icons::lucide;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::notice_card::NoticeTone;
use aiden_ui::components::text::empty_state;
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use rune::{El, ScrollSpec, Tx, col, el, icon, row};

use crate::approvals::{BotApprovalCardSlotProps, bot_approval_group_key};
use crate::chat_pane::{
    BOT_NEEDS_MODEL_LABEL, BOT_UNKNOWN_COST_CONFIRMATION, BotCard, BotChatPaneAction, BotChatPaneEdits,
    BotChatPaneState, BotPaneText, BotStatusKind, activity_word, elapsed_label, still_going_text,
};
use crate::chat_pause::BotSessionState;
pub use crate::composer_extras::{BotComposerExtras, ComposerKeyPreview};
use crate::look::asks::{lines, needs_you_header, note_card};
use crate::look::{
    Author, FaceView, GUTTER, ProseView, consent_dialog, in_column, jump_button, skeleton, sr_only, status_line,
    stop_row, toasts, watch_end,
};
use crate::running_routines::running_routines_line;

pub use asks::open_access_title;
pub(crate) use asks::plan_progress;
use asks::{access_card, approval_card, handoff_card, plan_card};
use cards::{callout, held_settings_card, interrupted_card, paused, saved_resume_callout, usage_limit_card};
use rows::Rows;

/// Where the card on show stands.
const SLOT: &str = "needs-you-slot";

type Cb<S> = crate::ActionCallback<S, BotChatPaneAction>;

/// Reference to a shared transcript image passed to [`BotChatPaneViewHooks::resolve_shared_image`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BotSharedImageRef<'a> {
    pub bot_id: &'a str,
    pub id: &'a str,
    pub name: &'a str,
    pub mime_type: &'a str,
    pub size: usize,
    pub data: &'a str,
}

/// Host-supplied approval-card renderer callback type for [`BotChatPaneViewHooks`].
pub type ApprovalCardRenderer<S> = Rc<dyn Fn(&BotApprovalCardSlotProps, &Cb<S>, &Pal, &Type) -> El>;

/// Host-supplied shared-image resolver callback type for [`BotChatPaneViewHooks`].
pub type SharedImageResolver = Rc<dyn Fn(&BotSharedImageRef<'_>) -> Option<rune::Image>>;

/// Host callback type for [`BotChatPaneViewHooks::over_transcript`].
pub type TranscriptOverlay = Rc<dyn Fn(El) -> El>;

/// [`BotChatPaneHooks`] that borrow nothing.
pub type BotChatPaneViewHooks<S> = BotChatPaneHooks<'static, S>;

/// Host-supplied rendering and image-resolution hooks for [`bot_chat_pane_view_with_hooks`].
///
/// Every hook defaults to `None`, falling back to the built-in Rune views so existing tests and
/// standalone mounts work out of the box while `aiden-desktop` can inject the real
/// `ChatApprovalCard` and decoded `rune::Image` previews.
pub struct BotChatPaneHooks<'a, S> {
    /// Custom approval-card renderer (e.g. `aiden-feature-approvals`'s `ChatApprovalCard`).
    /// Receives [`BotApprovalCardSlotProps`] (with Bot identity, Always option, repeat-count note,
    /// and `aiden-approvals` headline), the pane's action callback, palette, and type scale.
    pub render_approval_card: Option<ApprovalCardRenderer<S>>,
    /// Custom shared-image resolver returning a decoded [`rune::Image`] for a transcript image row.
    pub resolve_shared_image: Option<SharedImageResolver>,
    /// The person allows motion, so a running step shimmers.
    pub moves: bool,
    /// Adds what the app lays over the conversation (Find in chat) to the finished transcript.
    pub over_transcript: Option<TranscriptOverlay>,
    /// Draws the Bot's face on its cards; `true` asks for the large one.
    pub face: Option<FaceView>,
    /// Draws a reply's Markdown under a key; without it a reply is plain text.
    pub prose: Option<ProseView<'a>>,
    /// The connector apps the host drew for each [`BotTranscriptRow::McpApps`] row, by row id.
    pub connector_apps: HashMap<String, Vec<El>>,
}

impl<S> Default for BotChatPaneHooks<'_, S> {
    fn default() -> Self {
        Self {
            render_approval_card: None,
            resolve_shared_image: None,
            moves: false,
            over_transcript: None,
            face: None,
            prose: None,
            connector_apps: HashMap::new(),
        }
    }
}

impl<S> Clone for BotChatPaneHooks<'_, S> {
    fn clone(&self) -> Self {
        Self {
            render_approval_card: self.render_approval_card.clone(),
            resolve_shared_image: self.resolve_shared_image.clone(),
            moves: self.moves,
            over_transcript: self.over_transcript.clone(),
            face: self.face.clone(),
            prose: self.prose.clone(),
            connector_apps: self.connector_apps.clone(),
        }
    }
}

#[allow(clippy::too_many_arguments, reason = "view helper mirroring the React component props")]
pub(crate) fn button<S: 'static>(
    key: impl Into<String>,
    label: impl Into<String>,
    variant: Variant,
    size: Size,
    disabled: bool,
    cb: Cb<S>,
    action: BotChatPaneAction,
    p: &Pal,
    t: &Type,
) -> El {
    Button::<S>::new(key, label)
        .variant(variant)
        .size(size)
        .disabled(disabled)
        .on_press(move |s: &mut S, _tx: &mut Tx| {
            cb(s, action.clone());
        })
        .build(p, t)
}

/// Renders `BotChatPane` (`bot-chat-pane.tsx`) with default built-in views.
#[allow(clippy::too_many_arguments, reason = "mirrors the React props and edits the view binds")]
pub fn bot_chat_pane_view<S: 'static>(
    state: &BotChatPaneState,
    edits: &BotChatPaneEdits,
    edits_access: fn(&mut S) -> &mut BotChatPaneEdits,
    on_action: Cb<S>,
    on_text: crate::ActionCallback<S, BotPaneText>,
    p: &Pal,
    t: &Type,
) -> El {
    let hooks = BotChatPaneViewHooks::default();
    bot_chat_pane_view_with_hooks(state, edits, edits_access, on_action, on_text, &hooks, p, t)
}

/// Renders `BotChatPane` (`bot-chat-pane.tsx`) with host-supplied rendering and image-resolution
/// hooks (`ChatApprovalCard` slot and decoded `rune::Image` previews).
#[allow(clippy::too_many_arguments, reason = "mirrors the React props and edits the view binds")]
pub fn bot_chat_pane_view_with_hooks<S: 'static>(
    state: &BotChatPaneState,
    edits: &BotChatPaneEdits,
    edits_access: fn(&mut S) -> &mut BotChatPaneEdits,
    on_action: Cb<S>,
    on_text: crate::ActionCallback<S, BotPaneText>,
    hooks: &BotChatPaneHooks<'_, S>,
    p: &Pal,
    t: &Type,
) -> El {
    bot_chat_pane_view_with_hooks_and_composer(state, edits, edits_access, on_action, on_text, hooks, None, p, t)
}

/// [`bot_chat_pane_view_with_hooks`] plus optional host composer extras (a slash menu above the
/// composer input and a key hook that navigates and accepts it before the composer's own keys).
#[allow(clippy::too_many_arguments, reason = "mirrors the React props and edits the view binds")]
pub fn bot_chat_pane_view_with_hooks_and_composer<S: 'static>(
    state: &BotChatPaneState,
    edits: &BotChatPaneEdits,
    edits_access: fn(&mut S) -> &mut BotChatPaneEdits,
    on_action: Cb<S>,
    on_text: crate::ActionCallback<S, BotPaneText>,
    hooks: &BotChatPaneHooks<'_, S>,
    composer: Option<BotComposerExtras<S>>,
    p: &Pal,
    t: &Type,
) -> El {
    let host_provides_header = composer.is_some();
    let mut composer = composer.unwrap_or_default();
    let mut root = col().key("bot-chat-pane").w_full().grow(1.0).min_w(0.0).min_h(0.0).fill(p.background);
    // The host's header has the Bot's name and the panel's button already.
    if state.bot_found && !host_provides_header {
        root = root.child(own_header(state, &on_action, p, t));
    }
    if let Some(page) = page_state(state, &on_action, p, t) {
        return root.child(crate::look::page(page));
    }
    if state.snapshot.is_none() {
        return root.child(skeleton("bcp-loading", p));
    }

    // Status announcement live region (always mounted).
    let announced = state.status_activity().map(|activity| state.status_speech(&activity)).unwrap_or_default();
    root = root.child(sr_only(
        el().key("bot-status-announcement").role("status").a11y_hidden().child(text(announced, t.small, p.text)),
    ));
    root = root.child(conversation(state, hooks, &on_action, p, t));

    let mut footer = col().key("needs-you-footer").gap(8.0);
    footer = footer.children(needs_you(state, hooks, &on_action, p, t));
    if state.question().is_some() && state.question_on_show() {
        footer = footer.children(composer::question(state, edits, edits_access, &on_action, &on_text, p, t));
    } else {
        footer = footer.children(composer.palette.take());
        footer = footer
            .child(composer::message_box(state, edits, edits_access, &composer, &on_action, &on_text, p, t))
            .children((state.handoff().is_some() && state.is_running()).then(|| {
                // The composer's Send answers the card, so Stop stands under it while it waits.
                stop_row("bcp-handoff-stop", press(&on_action, BotChatPaneAction::Stop), p, t).pb(0.0)
            }));
    }
    root = root.child(col().w_full().min_w(0.0).items_center().px(GUTTER).pb(20.0).child(in_column(footer)));

    if state.cost_consent.is_some() {
        let act = |key: &str, label: &str, variant: Variant, action: BotChatPaneAction| {
            button(key, label, variant, Size::Medium, false, on_action.clone(), action, p, t)
        };
        let cancel = act("bcp-cost-cancel", "Cancel", Variant::Filled, BotChatPaneAction::CancelCostConsent);
        let confirm = act("bcp-cost-confirm", "Resume", Variant::Accent, BotChatPaneAction::ConfirmCostConsent);
        let title = format!("Resume {} with an unconfirmed charge?", state.bot_name);
        let close = press(&on_action, BotChatPaneAction::CancelCostConsent);
        let actions = vec![cancel, confirm];
        root =
            root.child(consent_dialog("bcp-cost-consent", title, BOT_UNKNOWN_COST_CONFIRMATION, actions, close, p, t));
    }
    if !state.toasts.is_empty() {
        root = root.child(notices(state, &on_action, p, t));
    }
    root
}

/// What a press does.
fn press<S: 'static>(cb: &Cb<S>, action: BotChatPaneAction) -> impl Fn(&mut S, &mut Tx) + 'static {
    let cb = cb.clone();
    move |s: &mut S, _tx: &mut Tx| cb(s, action.clone())
}

fn text(s: String, style: rune::TextStyle, color: rune::Color) -> El {
    rune::text(s).font(style).color(color)
}

/// The panel's copy of the hand-off card while it floats over the chat (`BotPanelHandoff`).
pub fn bot_panel_handoff<S: 'static>(state: &BotChatPaneState, on_action: Cb<S>, p: &Pal, t: &Type) -> El {
    match state.handoff() {
        Some(handoff) => handoff_card(state, handoff, false, None, &on_action, p, t),
        None => el(),
    }
}

/// The Bot's name and the panel's button, where the host draws no header of its own.
fn own_header<S: 'static>(state: &BotChatPaneState, on_action: &Cb<S>, p: &Pal, t: &Type) -> El {
    let label = if state.panel_open { "Hide panel" } else { "Show panel" };
    let toggle = Button::<S>::new("bcp-panel-toggle", label)
        .icon(&lucide::PANEL_RIGHT)
        .icon_only()
        .variant(Variant::Bar)
        .size(Size::Small)
        .on_press(press(on_action, BotChatPaneAction::TogglePanel))
        .build(p, t);
    row()
        .key("bcp-header")
        .w_full()
        .gap(8.0)
        .px(12.0)
        .py(6.0)
        .items_center()
        .child(text(state.bot_name.clone(), t.strong, p.text).grow(1.0).min_w(0.0).truncate())
        .child(toggle)
}

/// What stands in the middle of the page instead of a conversation.
fn page_state<S: 'static>(state: &BotChatPaneState, on_action: &Cb<S>, p: &Pal, t: &Type) -> Option<El> {
    let act = |key: &str, label: &str, action: BotChatPaneAction| {
        button(key, label, Variant::Accent, Size::Medium, false, on_action.clone(), action, p, t)
    };
    if !state.bot_found {
        let why = "This Bot may have been deleted.".to_owned();
        return Some(empty_state("Bot not found", Some(why), None, false, p, t).key("bcp-not-found"));
    }
    if state.snapshot.is_none() {
        if state.snapshot_loads == 0 || state.live_failed.is_none() {
            return None;
        }
        let title = "This chat didn’t open";
        let why = format!("Aiden couldn’t load {}’s chat.", state.bot_name);
        let retry = act("bcp-retry-open", "Try again", BotChatPaneAction::Reload);
        let page = empty_state(title, Some(why), Some(retry), false, p, t);
        return Some(page.key("bcp-open-failed").role("alert").label(title));
    }
    if matches!(state.session_state(), BotSessionState::NeedsModel) {
        let why = format!("Set up an AI model so {} can reply.", state.bot_name);
        let setup = act("bcp-needs-model-setup", "Set up", BotChatPaneAction::OpenProviders);
        return Some(
            empty_state(BOT_NEEDS_MODEL_LABEL, Some(why), Some(setup), false, p, t).key("bcp-needs-model").mt(40.0),
        );
    }
    None
}

/// The scrolling column: the messages, what the Bot does now, and the notice at its end.
fn conversation<S: 'static>(
    state: &BotChatPaneState,
    hooks: &BotChatPaneHooks<'_, S>,
    on_action: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let rows = state.transcript_rows();
    let shown_suggestion = cards::shown_suggestion_id(state, &rows);
    let view = Rows { state, hooks, shown_suggestion, on_action, p, t };
    let mut lines: Vec<El> = Vec::new();
    if state.live_failed.is_some() && state.live_stale {
        let retry = press(on_action, BotChatPaneAction::Reload);
        lines.push(stale_callout(("bcp-stale-alert", "bcp-stale-retry"), &state.bot_name, retry, p, t));
    }
    lines.extend(rows.iter().filter_map(|item| view.draw(item)));
    // Pending sends (echoes) after the transcript.
    for send in state.shown_sends() {
        lines.push(if send.queued {
            view.queued(format!("bcp-pending-queued-{}", send.request_id), &send.text, None)
        } else {
            let message = view.message(&format!("pending-{}", send.request_id), &send.text, "You", Author::Own);
            col().key(format!("bcp-pending-send-{}", send.request_id)).child(message)
        });
    }
    lines.extend(activity(state, hooks, p, t));
    let stopping = |id: &str| state.card_busy(&BotCard::RunningRoutine { routine_id: id.to_owned() }).is_some();
    let cb_stop = on_action.clone();
    let on_stop = Rc::new(move |s: &mut S, routine_id: String| {
        let (card, decision) = (BotCard::RunningRoutine { routine_id }, "stop".to_owned());
        cb_stop(s, BotChatPaneAction::AnswerCard { card, decision });
    });
    lines.extend(running_routines_line(state.running_routines(), stopping, on_stop, p, t));
    lines.extend(status_card(state, hooks, on_action, p, t));

    let mut transcript = col()
        .key("bcp-transcript")
        .role("region")
        .label("Chat")
        .focusable(true)
        .tab_index(-1)
        .w_full()
        .min_w(0.0)
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: true })
        .items_center()
        .px(GUTTER)
        .py(24.0)
        .gap(12.0)
        // As in React: the saved reply takes the streamed one's place, and nothing fades in or out.
        .instant_changes();
    for line in lines {
        transcript = transcript.child(in_column(line));
    }
    let cb = on_action.clone();
    let transcript = watch_end(transcript, state.scrolled_away, state.is_running(), move |s: &mut S, away| {
        cb(s, BotChatPaneAction::ScrolledAway(away));
    });
    let transcript = aiden_ui::components::shell::edge_faded(p, transcript);
    let transcript = match &hooks.over_transcript {
        Some(add) => add(transcript),
        None => transcript,
    };
    let body = col().w_full().grow(1.0).min_w(0.0).min_h(0.0).child(transcript);
    if state.scrolled_away || (state.scroll_height > state.scroll_viewport && !state.scroll_follow) {
        let cb = on_action.clone();
        let down = move |s: &mut S, tx: &mut Tx| {
            tx.scroll_to_bottom("bcp-transcript");
            cb(s, BotChatPaneAction::ScrollToBottom);
        };
        return body.child(jump_button("bcp-scroll-to-bottom", down, p, t));
    }
    body
}

/// "This is the last view of …": the conversation is an old one.
pub(crate) fn stale_callout<S: 'static>(
    keys: (&str, &str),
    bot_name: &str,
    retry: impl Fn(&mut S, &mut Tx) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let retry =
        Button::<S>::new(keys.1, "Try again").variant(Variant::Filled).size(Size::Small).on_press(retry).build(p, t);
    let line = format!("This is the last view of {bot_name}’s chat; Aiden couldn’t read the latest.");
    callout(row().key(keys.0.to_owned()).role("alert"), line, Some(Tone::Red), vec![retry], p, t)
}

/// What the Bot does now, and a word when it has been at it for long.
fn activity<S>(state: &BotChatPaneState, hooks: &BotChatPaneHooks<'_, S>, p: &Pal, t: &Type) -> Vec<El> {
    let Some(activity) = state.status_activity() else { return Vec::new() };
    let word = activity_word(&activity.phase, activity.app.as_deref(), state.wording);
    let follows = state.wording == crate::chat_pane::BotActivityWording::Follows && word != "Thinking";
    let detail = activity.step.as_ref().filter(|_| follows).and_then(|step| step.detail.clone());
    let elapsed = elapsed_label(activity.started_at, state.now_ms);
    let speech = state.status_speech(&activity);
    let mut out =
        vec![status_line("bcp-status-line", speech, &activity.phase, &word, detail, elapsed, hooks.moves, p, t)];
    if let Some(note) = still_going_text(&activity.phase, activity.started_at, state.last_progress_at, state.now_ms) {
        out.push(el().key("bcp-still-going").role("note").child(text(note.to_owned(), t.small, p.text3).wrap()));
    }
    out
}

/// The one notice the chat ends with, and what belongs to it.
fn status_card<S: 'static>(
    state: &BotChatPaneState,
    hooks: &BotChatPaneHooks<'_, S>,
    on_action: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> Vec<El> {
    let act = |key: &str, label: &str, variant: Variant, disabled: bool, action: BotChatPaneAction| {
        button(key, label, variant, Size::Small, disabled, on_action.clone(), action, p, t)
    };
    let session = state.session_state();
    let kind = state.status_card();
    let card = match kind {
        Some(BotStatusKind::SpendingNearing) => state.spending_notice().map(|notice| {
            let mark = icon(&lucide::CIRCLE_DOLLAR_SIGN, 14.0).color(p.status(Tone::Warning).ink).a11y_hidden();
            let line = text(notice.title, t.small, p.text2).min_w(0.0).wrap();
            row().key("bcp-spending-nearing").items_center().gap(6.0).px(4.0).child(mark).child(line)
        }),
        Some(BotStatusKind::SpendingReached) => state.spending_notice().map(|notice| {
            let change =
                act("bcp-spending-limits", "Change limits", Variant::Transparent, false, BotChatPaneAction::OpenLimits);
            let (label, busy) = (notice.allow_more_label.clone(), state.allow_more_in_flight);
            let allow = act("bcp-spending-allow-more", &label, Variant::Filled, busy, BotChatPaneAction::AllowMore);
            let icon = (&lucide::CIRCLE_DOLLAR_SIGN, NoticeTone::Warning);
            let body = lines([(notice.body.clone(), p.text2)], t);
            let label = "Spending limit reached";
            note_card("bcp-spending-card", label, icon, notice.title, Some(body), vec![change, allow], p, t)
                .role("alert")
        }),
        Some(BotStatusKind::Paused) => {
            let resume = act("bcp-paused-resume", "Resume", Variant::Accent, false, BotChatPaneAction::UnpauseBot);
            Some(paused("bcp-paused-card", &state.bot_name, resume, p, t))
        }
        Some(BotStatusKind::SavedResume) => Some(saved_resume_callout(state, on_action, p, t)),
        Some(BotStatusKind::Interrupted) => Some(interrupted_card(state, &session, on_action, p, t)),
        Some(BotStatusKind::ModelError) => match &session {
            BotSessionState::ModelError { message } if message == BotStartProblem::Folder.message() => {
                let label = format!("{} can’t find its folder", state.bot_name);
                let icon = (&lucide::CIRCLE_ALERT, NoticeTone::Red);
                let body = lines([(message.clone(), p.text2)], t);
                let card = note_card("bcp-folder-error", label.clone(), icon, label, Some(body), Vec::new(), p, t);
                Some(card.role("alert"))
            }
            BotSessionState::ModelError { message } => {
                let label = format!("{} can’t reach its AI model", state.bot_name);
                let providers = BotChatPaneAction::OpenProviders;
                let providers = act("bcp-model-providers", "Open Providers", Variant::Transparent, false, providers);
                let choose = BotChatPaneAction::OpenBotSettings;
                let choose = act("bcp-model-choose", "Choose a model", Variant::Filled, false, choose);
                let icon = (&lucide::CIRCLE_ALERT, NoticeTone::Red);
                let body = lines([(message.clone(), p.text2)], t);
                let actions = vec![providers, choose];
                let card = note_card("bcp-model-error", label.clone(), icon, label, Some(body), actions, p, t);
                Some(card.role("alert"))
            }
            _ => None,
        },
        Some(BotStatusKind::Plan) => state
            .plan()
            .map(|plan| plan_card(state, plan, plan.status == "active", hooks.face.as_ref(), on_action, p, t)),
        Some(BotStatusKind::UsageLimit) => {
            state.usage_limit.as_ref().map(|wait| usage_limit_card(state, wait, on_action, p, t))
        }
        None => None,
    };
    let mut out: Vec<El> = card.into_iter().collect();
    if let Some(error) = &state.resume_journal_error {
        let line = text(error.clone(), t.small, p.status(Tone::Red).ink).min_w(0.0).wrap();
        out.push(row().key("bcp-resume-error").role("alert").child(line));
    }
    if !state.saved_resumes.is_empty() && kind == Some(BotStatusKind::Interrupted) {
        // A saved Resume belongs to the interrupted turn, so it shows with that card too.
        out.push(saved_resume_callout(state, on_action, p, t));
    }
    out
}

/// What waits for the person, one card at a time, over the message box.
fn needs_you<S: 'static>(
    state: &BotChatPaneState,
    hooks: &BotChatPaneHooks<'_, S>,
    on_action: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> Vec<El> {
    let mut resolved = state.clone();
    resolved.resolve_needs_you();
    let announcement = text(resolved.needs_you_announcement.clone(), t.small, p.text);
    let mut out = vec![sr_only(el().key("needs-you-announcement").role("status").a11y_hidden().child(announcement))];
    if let Some((index, count)) = state.needs_you_position() {
        let step = |key: &str, label: &str, action: BotChatPaneAction| {
            Button::<S>::new(key, label).on_press(press(on_action, action))
        };
        let previous = step("needs-you-previous", "Previous", BotChatPaneAction::NeedsYouPrevious);
        let next = step("needs-you-next", "Next", BotChatPaneAction::NeedsYouNext);
        out.push(needs_you_header("needs-you-header", index, count, previous, next, p, t));
    }
    let face = hooks.face.as_ref();
    let slot = if let Some(current) = resolved.current_needs_you_key() {
        let card = if let Some(wait_id) = current.strip_prefix("handoff:") {
            let handoff = state.handoff().filter(|handoff| handoff.wait_id == wait_id);
            handoff.map(|handoff| handoff_card(state, handoff, true, face, on_action, p, t))
        } else if current.starts_with("approval:") {
            let group = state.approval_groups().into_iter().find(|group| {
                group.first().is_some_and(|first| format!("approval:{}", bot_approval_group_key(first)) == current)
            });
            group.map(|group| approval_card(state, &group, hooks, on_action, p, t))
        } else if current.starts_with("access:") {
            state.access_request().map(|request| access_card(state, request, face, on_action, p, t))
        } else if current.starts_with("plan:") {
            state.pending_plan().map(|plan| plan_card(state, plan, false, face, on_action, p, t))
        } else if let Some(id) = current.strip_prefix("issue:") {
            state.open_issue(id).map(|issue| crate::issue_card::in_chat_issue_card(state, id, issue, on_action, p, t))
        } else if let Some(id) = current.strip_prefix("change:") {
            state.held_change(id).map(|change| held_settings_card(state, id, change, on_action, p, t))
        } else {
            None
        };
        card.map(|card| crate::needs_you_card(SLOT, &current, state.needs_you_busy(), card))
    } else {
        state.approval_status.as_ref().map(|status| {
            let line = text(status.label().to_owned(), t.small, p.text2).min_w(0.0).wrap();
            let line = row().key("bcp-approval-status").role("status").w_full().justify_center().child(line);
            col().key(SLOT).w_full().child(line)
        })
    };
    out.extend(crate::needs_you_banner_stack("bot-composer-banner-stack", slot, p, t));
    out
}

fn notices<S: 'static>(state: &BotChatPaneState, on_action: &Cb<S>, p: &Pal, t: &Type) -> El {
    let mut items = Vec::new();
    for (i, toast) in state.toasts.iter().enumerate() {
        let line = text(toast.message.clone(), t.small, p.text).min_w(0.0).wrap();
        let mut item = row()
            .key(format!("bcp-toast-{i}"))
            .gap(8.0)
            .child(el().key(format!("bcp-toast-text-{i}")).min_w(0.0).child(line));
        if toast.action_label.as_deref() == Some("Manage") {
            let open = BotChatPaneAction::OpenApprovalsSettings;
            let key = format!("bcp-toast-action-{i}");
            item = item.child(button(
                key,
                "Manage",
                Variant::Transparent,
                Size::Small,
                false,
                on_action.clone(),
                open,
                p,
                t,
            ));
        }
        items.push(item);
    }
    toasts("bcp-toasts", items, p)
}
