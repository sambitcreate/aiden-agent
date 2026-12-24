//! The transcript's callouts and status lines (`message-list.tsx`): the provider failure card,
//! the interrupted reply, a live generation error, a hook-refused prompt and the agent activity
//! slot.

use aiden_markdown::MarkdownTheme;
use aiden_shared::provider_failure::{ProviderFailureV1, provider_failure_action, provider_failure_presentation};
use aiden_transcript_core::activity::{ActivityMark as CoreActivityMark, AgentActivity, AgentActivityPhase};
use aiden_ui::activity_mark::{self, ActivityMark as UiActivityMark, MarkProps};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::pal::Tone;
use rune::{El, LiveRegion, col, row, text};

use crate::host::{FailureActions, InterruptedReply, TranscriptHost};
use crate::shimmer::shimmer_label_with_find;
use crate::strings::{
    GENERATION_FAILED, HOOK_BLOCKED, INTERRUPTED_CHECK, INTERRUPTED_RESUME_HINT, INTERRUPTED_SAVED_APPROVAL,
    REPLY_INTERRUPTED, RESUME, RETRY_NOW, SAVED_APPROVAL_REQUESTS, SWITCH_MODEL,
};

/// `Callout`: `rounded-card p-3 gap-1`, a status surface when toned.
fn callout(key: String, tone: Option<Tone>, theme: &MarkdownTheme) -> El {
    let fill = tone.map_or(theme.pal.well, |t| theme.pal.status(t).surface);
    col().key(key).w_full().min_w(0.0).gap(4.0).padding(12.0).radius(aiden_theme::generated::RADII.card).fill(fill)
}

/// `ProviderFailureCallout`: fixed, private-safe copy and, on the latest failed reply only,
/// its action and Switch model.
pub fn provider_failure<H: TranscriptHost + 'static>(
    key: &str,
    message_id: &str,
    failure: &ProviderFailureV1,
    actions: Option<&FailureActions>,
    theme: &MarkdownTheme,
) -> El {
    let p = &theme.pal;
    let t = &theme.ty;
    let presentation = provider_failure_presentation(failure);
    let action = provider_failure_action(failure);
    let red = p.status(Tone::Red);
    let mut card = callout(key.to_owned(), Some(Tone::Red), theme)
        .role("alert")
        .live_region(LiveRegion::Assertive)
        .child(text(presentation.title).font(t.small_strong).color(red.ink))
        .child(text(presentation.description).font(t.small).color(p.text2).wrap().mt(2.0));
    if let Some(actions) = actions.filter(|a| a.message_id == message_id) {
        let id = message_id.to_owned();
        let mut buttons = row().mt(8.0).flex_wrap().items_center().gap(8.0).child(
            Button::<H>::new(format!("{key}-action"), action.label())
                .size(Size::Small)
                .disabled(actions.busy)
                .reduced(theme.reduced_motion)
                .on_press(move |h, tx| h.provider_failure_action(&id, action, tx))
                .build(p, t),
        );
        if actions.switch_model {
            buttons = buttons.child(
                Button::<H>::new(format!("{key}-switch"), SWITCH_MODEL)
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .disabled(actions.busy)
                    .reduced(theme.reduced_motion)
                    .on_press(|h, tx| h.switch_model(tx))
                    .build(p, t),
            );
        }
        card = card.child(buttons);
    }
    card
}

/// `InterruptedReplyCallout`: Resume is never automatic.
pub fn interrupted<H: TranscriptHost + 'static>(reply: &InterruptedReply, theme: &MarkdownTheme) -> El {
    let p = &theme.pal;
    let t = &theme.ty;
    let mut card = callout("interrupted-reply".to_owned(), None, theme)
        .role("status")
        .child(text(REPLY_INTERRUPTED).font(t.small_strong).color(p.text));
    if reply.approval_summaries.is_empty() {
        card = card.child(text(INTERRUPTED_RESUME_HINT).font(t.small).color(p.text2).wrap().mt(2.0));
    } else {
        let mut list = col().role("list").label(SAVED_APPROVAL_REQUESTS).mt(4.0).gap(2.0);
        for summary in &reply.approval_summaries {
            list = list.child(text(summary.clone()).role("listitem").font(t.small).color(p.text).wrap());
        }
        card = card
            .child(text(INTERRUPTED_SAVED_APPROVAL).font(t.small).color(p.text2).wrap().mt(2.0))
            .child(list)
            .child(text(INTERRUPTED_CHECK).font(t.small).color(p.text2).wrap().mt(4.0));
    }
    card.child(
        row().mt(8.0).child(
            Button::<H>::new("interrupted-reply-resume", RESUME)
                .size(Size::Small)
                .disabled(reply.busy)
                .reduced(theme.reduced_motion)
                .on_press(|h, tx| {
                    h.transcript_effect(
                        aiden_transcript_core::effects::TranscriptEffect::ResumeInterrupted {
                            chat_id: h.transcript().chat_id.clone(),
                        },
                        tx,
                    )
                })
                .build(p, t),
        ),
    )
}

/// The live generation error: an alert that carries its reason.
pub fn generation_failed(error: &str, theme: &MarkdownTheme) -> El {
    let p = &theme.pal;
    let t = &theme.ty;
    callout("generation-error".to_owned(), Some(Tone::Red), theme)
        .role("alert")
        .live_region(LiveRegion::Assertive)
        .child(text(GENERATION_FAILED).font(t.small_strong).color(p.status(Tone::Red).ink))
        .child(text(error.to_owned()).font(t.small).color(p.text2).wrap().mt(2.0))
}

/// `HookBlockedMark`: the prompt never reached the model.
pub fn hook_blocked(key: &str, reason: &str, theme: &MarkdownTheme) -> El {
    let p = &theme.pal;
    let red = p.status(Tone::Red);
    row().w_full().justify_end().child(
        text(format!("{HOOK_BLOCKED}\n{reason}"))
            .key(key.to_owned())
            .font(theme.ty.small)
            .color(red.ink)
            .wrap()
            .max_w(super::bubble::USER_BUBBLE_MAX_W)
            .px(10.0)
            .py(4.0)
            .radius(aiden_theme::generated::RADII.menu)
            .fill(red.surface),
    )
}

fn ui_activity_mark(mark: CoreActivityMark) -> UiActivityMark {
    match mark {
        CoreActivityMark::Bounce => UiActivityMark::Bounce,
        CoreActivityMark::Glance => UiActivityMark::Glance,
        CoreActivityMark::ScanGrid => UiActivityMark::ScanGrid,
        CoreActivityMark::QuadShuffle => UiActivityMark::QuadShuffle,
        CoreActivityMark::Compose => UiActivityMark::Compose,
        CoreActivityMark::TriStep => UiActivityMark::TriStep,
    }
}

/// `AgentActivityTransition`: one fixed-height slot so the bottom edge never moves as steps
/// hand off. Find in chat paints its label once (never the shimmer's duplicate) and the
/// Retry now button, as React's `findChatMatches` walks this slot inside the transcript.
pub fn agent_activity<H: TranscriptHost + 'static>(
    activity: Option<&AgentActivity>,
    reserve: bool,
    paused: bool,
    theme: &MarkdownTheme,
    find: Option<&crate::chat_find_bar::FindPaint<'_>>,
) -> Option<El> {
    if activity.is_none() && !reserve {
        return None;
    }
    let p = &theme.pal;
    let t = &theme.ty;
    let limited = activity.is_some_and(|a| a.phase == AgentActivityPhase::Limited);
    let mut slot = row().key("agent-activity-slot").items_center().h(if limited { 28.0 } else { 24.0 });
    if let Some(a) = activity {
        let shimmer = matches!(
            a.phase,
            AgentActivityPhase::Thinking | AgentActivityPhase::Loading | AgentActivityPhase::Visualizing
        );
        let mark = activity_mark::view(
            MarkProps { mark: ui_activity_mark(a.mark), size: 20.0, active: !paused, level: None },
            p.text,
            theme.reduced_motion,
            0.0,
        );
        let mut line = row()
            .key("agent-activity")
            .role("status")
            .live_region(LiveRegion::Polite)
            .items_center()
            .gap(8.0)
            .min_w(0.0)
            .child(mark)
            .child(
                shimmer_label_with_find(
                    "agent-activity-label",
                    &a.label,
                    shimmer,
                    paused || theme.reduced_motion,
                    t.small,
                    p,
                    find,
                )
                .help(a.label.clone()),
            );
        if limited && a.can_retry_now == Some(true) {
            line = line.child(crate::chat_find_bar::painted(
                find,
                Button::<H>::new("agent-activity-retry", RETRY_NOW)
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .reduced(theme.reduced_motion)
                    .on_press(|h, tx| h.retry_usage_limit(tx))
                    .build(p, t),
            ));
        }
        slot = slot.child(line);
    }
    Some(slot)
}
