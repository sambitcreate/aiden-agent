//! The cards over a paired computer's chat for what its run waits for: an approval or a question,
//! to answer here or only to read (`remote-chat-view.tsx`: `ReadOnlyApprovalCard`,
//! `ReadOnlyQuestionCard`, and the shared approval card).

use aiden_approvals::card_model::{ApprovalCardSource, approval_command, approval_headline};
use aiden_composer_core::ask_user_question::AskUserQuestionPrompt;
use aiden_feature_approvals::{ApprovalsState, PendingApproval};
use aiden_icons::lucide;
use aiden_peer::hosts::remote_stream_translator::RemoteRunApprovalPrompt;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::pal::{Tone, to_shadow};
use aiden_ui::shape::ShapeExt;
use aiden_ui::{Pal, Type};
use rune::{Align, El, col, icon, row, text};

use super::RemoteChatViewSnapshot;

/// `.approval-well`: `calc(var(--radius-composer) - 16px)`.
const WELL_RADIUS: f32 = RADII.composer - 16.0;
/// `.approval-icon-tile`.
const ICON_TILE_RADIUS: f32 = 14.0;

/// `composer-shell bg-popover p-4 shadow-composer`.
fn shell(key: String, label: String, p: &Pal) -> El {
    let card =
        col().key(key).role("region").label(label).w_full().padding(16.0).squircle(RADII.composer).fill(p.popover);
    p.elevation.composer.iter().fold(card, |card, shadow| card.box_shadow(to_shadow(shadow)))
}

fn note(words: &str, mt: f32, p: &Pal, t: &Type) -> El {
    text(words.to_owned()).font(t.small).color(p.text2).align(Align::Center).wrap().mt(mt)
}

fn approval_source(prompt: &RemoteRunApprovalPrompt) -> ApprovalCardSource {
    ApprovalCardSource { tool_name: prompt.tool_name.clone(), summary: prompt.summary.clone(), preview: None }
}

/// The icon tile and the headline, centred.
fn approval_head(source: &ApprovalCardSource, p: &Pal, t: &Type) -> El {
    let glyph =
        if approval_command(source).is_some() { &lucide::SQUARE_TERMINAL } else { &lucide::SHIELD_QUESTION_MARK };
    let tile = row()
        .size(44.0, 44.0)
        .items_center()
        .justify_center()
        .squircle(ICON_TILE_RADIUS)
        .fill(p.fill_accent.rest)
        .child(icon(glyph, 20.0).color(p.fill_accent.foreground));
    let title = row()
        .items_center()
        .justify_center()
        .gap(6.0)
        .mt(10.0)
        .child(text(approval_headline(source)).font(t.strong).color(p.text).align(Align::Center).wrap());
    col().w_full().items_center().child(tile).child(title)
}

/// The words of the request, as code.
fn summary_well(words: String, p: &Pal, t: &Type) -> El {
    col()
        .w_full()
        .mt(12.0)
        .px(16.0)
        .py(12.0)
        .squircle(WELL_RADIUS)
        .fill(p.well)
        .child(text(words).font(t.small.family(t.code.family)).color(p.text).wrap())
}

pub(crate) fn read_only_approval_card(prompt: &RemoteRunApprovalPrompt, reason: &str, p: &Pal, t: &Type) -> El {
    shell(format!("remote-ro-approval-{}", prompt.approval_id), prompt.tool_name.clone(), p)
        .child(approval_head(&approval_source(prompt), p, t))
        .child(summary_well(prompt.summary.clone(), p, t))
        .child(note(reason, 10.0, p, t))
}

/// The waiting approvals of `snap`'s run as the shared card takes them (`ChatApprovalCard` in
/// `remote-chat-view.tsx`): the first is on the card with its scopes and details, unless it can only be
/// read here. An approval that left the run leaves the card without an answered line.
pub fn present_remote_approvals(state: &mut ApprovalsState, snap: &RemoteChatViewSnapshot) {
    let live = !snap.run.ended && snap.run.run_id.is_some() && snap.can_respond_approval;
    let Some(first) = snap.run.approvals.first().filter(|_| live) else {
        if state.pending.is_some() {
            *state = ApprovalsState::default();
        }
        return;
    };
    let mut pending = PendingApproval::new(&first.approval_id, &first.tool_name, &first.summary);
    pending.scopes = first.scopes.clone().unwrap_or_default();
    pending.can_allow = first.can_allow;
    pending.details.clone_from(&first.details);
    state.present(pending, snap.run.approvals.len());
}

/// The tile, the heading and what follows it, side by side.
fn question_card(key: String, body: impl FnOnce(El) -> El, p: &Pal, t: &Type) -> El {
    let warning = p.status(Tone::Warning);
    let tile = row()
        .size(36.0, 36.0)
        .items_center()
        .justify_center()
        .squircle(ICON_TILE_RADIUS)
        .fill(warning.surface)
        .child(icon(&lucide::MESSAGE_CIRCLE_QUESTION_MARK, 16.0).color(warning.ink));
    let heading = text("Aiden is asking a question").font(t.small_strong).color(p.text);
    let words = body(col().min_w(0.0).grow(1.0).shrink().child(heading));
    shell(key, "Aiden is asking a question".to_owned(), p)
        .child(row().w_full().items_start().gap(12.0).child(tile).child(words))
}

/// The question's options, drawn in the pane only when no composer is mounted (the app mounts the
/// shared composer, whose `AskUserQuestionComposer` answers on the host).
pub(crate) fn interactive_question_card<S: 'static>(prompt: &AskUserQuestionPrompt, p: &Pal, t: &Type) -> El {
    let options = |mut words: El| {
        for (qi, q) in prompt.questions.iter().enumerate() {
            let mut options = row().role("group").label(q.header.clone()).flex_wrap().gap(6.0).mt(8.0);
            for (oi, option) in q.options.iter().enumerate() {
                let key = format!("remote-q-{}-{qi}-{oi}", prompt.prompt_id);
                let button = Button::<S>::new(key, option.label.clone()).variant(Variant::Filled).size(Size::Small);
                options = options.child(button.disabled(true).build(p, t));
            }
            words = words.child(text(q.question.clone()).font(t.small).color(p.text).wrap().mt(2.0)).child(options);
        }
        words
    };
    question_card(format!("remote-question-{}", prompt.prompt_id), options, p, t)
}

pub(crate) fn read_only_question_card(prompt: &AskUserQuestionPrompt, reason: &str, p: &Pal, t: &Type) -> El {
    let questions = |words: El| {
        prompt
            .questions
            .iter()
            .fold(words, |words, q| words.child(text(q.question.clone()).font(t.small).color(p.text2).wrap().mt(2.0)))
            .child(text(reason.to_owned()).font(t.small).color(p.text3).wrap().mt(6.0))
    };
    question_card(format!("remote-ro-question-{}", prompt.prompt_id), questions, p, t)
}
