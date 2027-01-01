//! What stands at the foot of the chat: the message box, or the question that takes its place
//! (`renderer/components/composer.tsx`, `ask-user-question-composer.tsx`).

use std::rc::Rc;

use aiden_ui::{Pal, Type};
use rune::{El, Key, KeyEvent, Tx, col, edit_access, row, text_input};

use super::{Cb, SLOT, press, text};
use crate::chat_pane::{BotChatPaneAction, BotChatPaneEdits, BotChatPaneState, BotPaneText};
use crate::composer_busy::{box_is_empty, queue_button};
use crate::composer_extras::{BotComposerExtras, approval_key};
use crate::look::question::{QuestionCard, QuestionStep, question_card};
use crate::look::{
    ComposerShell, attach_button, attachment_chip, attachment_strip, composer_shell, send_button, stop_button,
    stop_row, voice_button,
};

/// How the view reaches the text boxes in the host's state.
pub(super) type Edits<S> = fn(&mut S) -> &mut BotChatPaneEdits;
type OnText<S> = crate::ActionCallback<S, BotPaneText>;

/// The question on show, with the chat's own Stop under it.
#[allow(clippy::too_many_arguments, reason = "mirrors the React props and edits the view binds")]
pub(super) fn question<S: 'static>(
    state: &BotChatPaneState,
    edits: &BotChatPaneEdits,
    edits_access: Edits<S>,
    on_action: &Cb<S>,
    on_text: &OnText<S>,
    p: &Pal,
    t: &Type,
) -> Option<El> {
    let (pending, asked) = (state.question()?, state.current_question()?);
    let custom = state.question_draft.custom_open.then(|| {
        let cb_text = on_text.clone();
        text_input(&edits.question_custom, t.regular)
            .key("bcp-question-custom")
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
        prefix: "bcp",
        questions: &pending.questions,
        slot: SLOT,
        draft: &state.question_draft,
        custom,
        answering: state.question_answering,
        choose: Rc::new(move |s: &mut S, label| cb_choose(s, BotChatPaneAction::SelectQuestionOption { label })),
        step: Rc::new(move |s: &mut S, step| {
            let action = match step {
                QuestionStep::ToggleCustom => BotChatPaneAction::ToggleQuestionCustom,
                QuestionStep::Show(index) => BotChatPaneAction::ShowQuestion { index },
                QuestionStep::Submit => BotChatPaneAction::SubmitQuestion,
                QuestionStep::Skip => BotChatPaneAction::SkipQuestion,
                QuestionStep::Close => BotChatPaneAction::CloseQuestion,
            };
            cb_step(s, action);
        }),
    };
    let card = question_card(card, p, t)?;
    let stop = stop_row("bcp-question-stop", press(on_action, BotChatPaneAction::Stop), p, t);
    Some(col().w_full().min_w(0.0).child(card).child(stop))
}

/// The files that go with the next message.
fn attachments<S: 'static>(
    state: &BotChatPaneState,
    pictures: &[Option<rune::Image>],
    on_action: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> Option<El> {
    let count = state.attached_photos.max(state.attachments.len());
    let chips = state.attachments.iter().enumerate().map(|(index, file)| {
        let keys = (format!("bcp-attachment-{}", file.id), format!("bcp-attachment-remove-{}", file.id));
        let remove = press(on_action, BotChatPaneAction::RemoveAttachment { id: file.id.clone() });
        attachment_chip(keys, &file.name, pictures.get(index).and_then(Option::as_ref), remove, p, t)
    });
    (count > 0).then(|| attachment_strip("bcp-attachments", count, chips.collect(), p, t))
}

/// The message box.
#[allow(clippy::too_many_arguments, reason = "mirrors the React props and edits the view binds")]
pub(super) fn message_box<S: 'static>(
    state: &BotChatPaneState,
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
    let running = state.is_running();
    let has_handoff = state.handoff().is_some();
    let (cb_text, cb_enter) = (on_text.clone(), on_action.clone());
    let (cb_escape, cb_shortcut) = (on_action.clone(), on_action.clone());
    // Without a card to answer, ⌘↩ and ⌘⌫ stay the message box's own keys.
    let on_keys = state.approval_on_keys().filter(|_| composer.heard.is_empty());
    let queues = running && !blocked && !has_handoff;
    let escape_stops = state.escape_stops();
    let hearing = composer.hearing(&edits.composer);
    let (readiness, previewing) = (blocked, hearing.is_some());
    let blocked = blocked || previewing;
    let input = text_input(hearing.as_ref().unwrap_or(&edits.composer), t.regular)
        .read_only(previewing)
        .key("bcp-composer")
        .role("textbox")
        .label(placeholder.clone())
        .placeholder(placeholder, p.text2)
        .color(p.text)
        .on_edit(edit_access(move |s: &mut S| &mut edits_access(s).composer))
        .on_input_change(move |s: &mut S, tx| {
            let edits = edits_access(s);
            edits.typed.changed(&edits.composer, tx.input_cause(), true);
            let value = edits.composer.text.clone();
            cb_text(s, BotPaneText::Composer(value));
        })
        .on_submit(move |s: &mut S, _tx: &mut Tx| {
            if blocked {
                return;
            }
            cb_enter(s, if running && !has_handoff { BotChatPaneAction::Queue } else { BotChatPaneAction::Send });
        });
    let input = composer.attach(input, move |s: &mut S, ev: &KeyEvent, tx: &mut Tx| {
        // Heard before the field, which would give up the keyboard on Escape.
        if ev.key == Key::Escape && escape_stops && !previewing && box_is_empty(&edits_access(s).composer) {
            cb_escape(s, BotChatPaneAction::Stop);
            return true;
        }
        let Some(allow) = approval_key(ev) else { return false };
        let action = match &on_keys {
            Some(wait_id) => BotChatPaneAction::ApprovalShortcut { wait_id: wait_id.clone(), allow },
            None if allow && queues => BotChatPaneAction::Queue,
            None => return false,
        };
        // A key still held down was pressed for something else than this card.
        if !tx.key_repeat() {
            cb_shortcut(s, action);
        }
        true
    });

    let attach = attach_button("bcp-attach", press(on_action, BotChatPaneAction::OpenAttachmentPicker), p, t);
    let listen = press(on_action, BotChatPaneAction::ToggleVoiceInput);
    let voice = voice_button("bcp-voice", state.voice_state, listen, p, t);
    let mut trailing = vec![voice];
    let stop = || stop_button("bcp-stop-generating", press(on_action, BotChatPaneAction::Stop), p, t);
    if running && !has_handoff {
        let cb = on_action.clone();
        let can_send = !blocked && !state.nothing_to_send();
        trailing.push(queue_button("bcp", can_send, move |s: &mut S| cb(s, BotChatPaneAction::Queue), p, t));
        trailing.push(stop());
    } else {
        // The Bot has yet to take the message: it may still wait for a connector.
        let stops = state.can_stop() && !has_handoff;
        if stops {
            trailing.push(stop());
        }
        if !stops || !state.nothing_to_send() {
            let send = send_button("bcp-send")
                .disabled(blocked || state.nothing_to_send())
                .on_press(press(on_action, BotChatPaneAction::Send))
                .build(p, t);
            trailing.push(send);
        }
    }
    let status = state.composer_readiness_message().filter(|_| readiness).map(|message| {
        row().key("bcp-composer-readiness").role("status").child(text(message, t.small, p.text2).min_w(0.0).wrap())
    });
    let shell = ComposerShell {
        input,
        attachments: attachments(state, &composer.thumbnails, on_action, p, t),
        status,
        leading: vec![attach],
        trailing,
    };
    let card = composer_shell(composer.mount_card(col().key("bcp-composer-card")), "bcp-composer-actions", shell, p);
    composer.drop_sign("bcp-composer-drop-sign", card, p, t)
}
