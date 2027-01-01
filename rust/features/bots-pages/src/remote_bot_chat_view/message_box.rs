//! What stands at the foot of a paired Bot's chat: the message box, or the question that takes its
//! place.

use std::rc::Rc;

use aiden_ui::{Pal, Type};
use rune::{El, Key, KeyEvent, Tx, col, edit_access, row, text_input};

use super::view::{Cb, press, running};
use super::{RemoteBotChatAction, RemoteBotChatViewState, RemoteBotOperation};
use crate::chat_pane::{BotChatPaneEdits, BotPaneText};
use crate::composer_busy::{box_is_empty, queue_button};
use crate::composer_extras::{BotComposerExtras, approval_key};
use crate::look::question::{QuestionCard, QuestionStep, question_card};
use crate::look::{
    ComposerShell, attach_button, attachment_chip, attachment_strip, composer_shell, send_button, stop_button,
    stop_row, voice_button, words,
};

/// How the view reaches the text boxes in the host's state.
type Edits<S> = fn(&mut S) -> &mut BotChatPaneEdits;
type OnText<S> = crate::ActionCallback<S, BotPaneText>;

/// The question on show, with the chat's own Stop under it.
#[allow(clippy::too_many_arguments, reason = "mirrors the React props and edits the view binds")]
pub(super) fn question<S: 'static>(
    state: &RemoteBotChatViewState,
    edits: &BotChatPaneEdits,
    edits_access: Edits<S>,
    on_action: &Cb<S>,
    on_text: &OnText<S>,
    p: &Pal,
    t: &Type,
) -> Option<El> {
    let (pending, asked) = (state.pending_question()?, state.question_on_card()?);
    let custom = state.question.custom_open.then(|| {
        let cb_text = on_text.clone();
        text_input(&edits.question_custom, t.regular)
            .key("rb-question-custom")
            .label(format!("Custom answer for {}", asked.question))
            .placeholder("Type your answer".to_owned(), p.text2)
            .color(p.text)
            .on_edit(edit_access(move |s: &mut S| &mut edits_access(s).question_custom))
            .on_input_change(move |s: &mut S, _tx| {
                let value = edits_access(s).question_custom.text.clone();
                cb_text(s, BotPaneText::QuestionCustom(value));
            })
    });
    let (cb_choose, cb_step) = (on_action.clone(), on_action.clone());
    let card = QuestionCard {
        prefix: "rb",
        questions: &pending.questions,
        slot: super::cards::SLOT,
        draft: &state.question,
        custom,
        answering: state.is_busy(RemoteBotOperation::Answer),
        choose: Rc::new(move |s: &mut S, label| cb_choose(s, RemoteBotChatAction::SelectQuestionOption { label })),
        step: Rc::new(move |s: &mut S, step| {
            let action = match step {
                QuestionStep::ToggleCustom => RemoteBotChatAction::ToggleQuestionCustom,
                QuestionStep::Show(index) => RemoteBotChatAction::ShowQuestion { index },
                QuestionStep::Submit => RemoteBotChatAction::SubmitQuestion,
                QuestionStep::Skip => RemoteBotChatAction::SkipQuestion,
                QuestionStep::Close => RemoteBotChatAction::CloseQuestion,
            };
            cb_step(s, action);
        }),
    };
    let card = question_card(card, p, t)?;
    let stop = stop_row("rb-question-stop", press(on_action, RemoteBotChatAction::Stop), p, t);
    Some(col().w_full().min_w(0.0).child(card).child(stop))
}

/// Stop, while the composer's Send answers a hand-off.
pub(super) fn handoff_stop<S: 'static>(
    state: &RemoteBotChatViewState,
    on_action: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> Option<El> {
    let waits = state.handoff().is_some() && running(state);
    waits.then(|| stop_row("rb-handoff-stop", press(on_action, RemoteBotChatAction::Stop), p, t).pb(0.0))
}

/// The files that go with the next message.
fn attachments<S: 'static>(
    state: &RemoteBotChatViewState,
    pictures: &[Option<rune::Image>],
    on_action: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> Option<El> {
    let count = state.attachments.len();
    let chips = state.attachments.iter().enumerate().map(|(index, file)| {
        let keys = (format!("rb-attachment-{index}"), format!("rb-attachment-remove-{index}"));
        let remove = press(on_action, RemoteBotChatAction::RemoveAttachment { index });
        attachment_chip(keys, &file.name, pictures.get(index).and_then(Option::as_ref), remove, p, t)
    });
    (count > 0).then(|| attachment_strip("rb-attachments", count, chips.collect(), p, t))
}

/// The message box.
#[allow(clippy::too_many_arguments, reason = "mirrors the React props and edits the view binds")]
pub(super) fn message_box<S: 'static>(
    state: &RemoteBotChatViewState,
    edits: &BotChatPaneEdits,
    edits_access: Edits<S>,
    composer: &BotComposerExtras<S>,
    on_action: &Cb<S>,
    on_text: &OnText<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let placeholder = state.composer_placeholder();
    let blocked = state.composer_blocked();
    let running = running(state);
    let has_handoff = state.handoff().is_some();
    let offers_queue = state.offers_queue();
    let cb_text = on_text.clone();
    let (cb_enter, cb_escape, cb_command) = (on_action.clone(), on_action.clone(), on_action.clone());
    let (escape_stops, approval_keys) =
        (state.escape_stops(), state.approval_keys().filter(|_| composer.heard.is_empty()));
    // ⌘↩ answers an approval first when one can be allowed here.
    let queues = running && offers_queue && !blocked && !has_handoff && !state.approval_shortcut_offered(true);
    let hearing = composer.hearing(&edits.composer);
    let (readiness, previewing) = (blocked, hearing.is_some());
    let blocked = blocked || previewing;
    let input = text_input(hearing.as_ref().unwrap_or(&edits.composer), t.regular)
        .read_only(previewing)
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
            let action = if has_handoff || !running {
                RemoteBotChatAction::Send
            } else if offers_queue {
                RemoteBotChatAction::Queue
            } else {
                return;
            };
            cb_enter(s, action);
        });
    let input = composer.attach(input, move |s: &mut S, ev: &KeyEvent, tx: &mut Tx| {
        // Heard before the field, which would give up the keyboard on Escape.
        if ev.key == Key::Escape && escape_stops && !previewing && box_is_empty(&edits_access(s).composer) {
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

    let pick = press(on_action, RemoteBotChatAction::PickAttachments);
    let attach = attach_button("rb-attach", pick, p, t).label("Attach files");
    let listen = press(on_action, RemoteBotChatAction::ToggleVoiceInput);
    let mut trailing = vec![voice_button("rb-voice", state.voice_state, listen, p, t)];
    if running && !has_handoff {
        if offers_queue {
            let cb = on_action.clone();
            let can_send = !blocked && !state.nothing_to_send();
            trailing.push(queue_button("rb", can_send, move |s: &mut S| cb(s, RemoteBotChatAction::Queue), p, t));
        }
        trailing.push(stop_button("rb-stop-generating", press(on_action, RemoteBotChatAction::Stop), p, t));
    } else {
        let send = send_button("rb-send")
            .disabled(blocked || state.nothing_to_send())
            .on_press(press(on_action, RemoteBotChatAction::Send));
        trailing.push(send.build(p, t));
    }
    let status = state.composer_readiness_message().filter(|_| readiness).map(|message| {
        row().key("rb-composer-readiness").role("status").child(words(message, t.small, p.text2).min_w(0.0).wrap())
    });
    let shell = ComposerShell {
        input,
        attachments: attachments(state, &composer.thumbnails, on_action, p, t),
        status,
        leading: vec![attach],
        trailing,
    };
    let card = composer_shell(composer.mount_card(col().key("rb-composer-card")), "rb-composer-actions", shell, p);
    composer.drop_sign("rb-composer-drop-sign", card, p, t)
}
