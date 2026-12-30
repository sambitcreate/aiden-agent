//! The rows of the conversation (`BotTranscriptEntry` in `renderer/main/bots/bot-chat-pane.tsx`).

use std::rc::Rc;

use aiden_icons::lucide;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::{Pal, Type};
use rune::{El, Tx, col, icon, row};
use serde_json::Value;

use super::cards::{
    connect_card, failed_turn, folded, lesson_card, routine_proposal_view, settings_receipt, skill_proposal_view,
    skipped_routine_row, stopped_note, undo_line, wake_up_row,
};
use super::{BotChatPaneHooks, BotSharedImageRef, Cb, button, press, text};
use crate::activity_recap::{BotActivityRecapProps, BotActivityRecapState, WorkDetailsMode, bot_activity_recap};
use crate::chat_pane::{
    BOT_FAILED_TURN_TEXT, BOT_INTERRUPTED_TEXT, BotCard, BotChatPaneAction, BotChatPaneState, file_base_name, json_str,
};
use crate::look::{
    Author, MessageMenu, exchange_line, link_note, message_row, own_bubble, picture, picture_tile, quiet_note, receipt,
    receipt_button,
};
use crate::running_routines::routine_report_card;
use crate::transcript_rows::BotTranscriptRow;
use crate::turns::{BotFileOperation, BotHandoffOutcome, BotNoticeKind};

/// What every row is drawn with.
pub(super) struct Rows<'a, S> {
    pub(super) state: &'a BotChatPaneState,
    pub(super) hooks: &'a BotChatPaneHooks<'a, S>,
    pub(super) shown_suggestion: Option<String>,
    pub(super) on_action: &'a Cb<S>,
    pub(super) p: &'a Pal,
    pub(super) t: &'a Type,
}

impl<S: 'static> Rows<'_, S> {
    /// A message with its Copy and Reply menu: an own one in a bubble on the right, the Bot's as
    /// plain prose on the left.
    pub(super) fn message(&self, id: &str, body: &str, from: &str, side: Author) -> El {
        let (p, t) = (self.p, self.t);
        let key = format!("bcp-message-text-{id}");
        let content = match side {
            Author::Own => own_bubble(text(body.to_owned(), t.regular, p.text).key(key), false, p),
            Author::Bot => self.prose(&key, body),
        };
        self.with_menu(id, body, from, side, content)
    }

    /// What the Bot wrote, as Markdown where the host draws it.
    fn prose(&self, key: &str, body: &str) -> El {
        let words = match &self.hooks.prose {
            Some(prose) => prose(key, body),
            None => text(body.to_owned(), self.t.regular, self.p.text).w_full().min_w(0.0).wrap(),
        };
        col().key(key.to_owned()).w_full().min_w(0.0).child(words)
    }

    fn with_menu(&self, id: &str, body: &str, from: &str, side: Author, content: El) -> El {
        let (cb_open, cb_copy, cb_reply) = (self.on_action.clone(), self.on_action.clone(), self.on_action.clone());
        let (own_id, copied, quoted) = (id.to_owned(), body.to_owned(), body.to_owned());
        let menu = MessageMenu {
            row_key: format!("bcp-message-{id}"),
            trigger_key: format!("bcp-message-actions-{id}"),
            menu_key: format!("bcp-message-menu-{id}-menu"),
            copy_key: format!("bcp-message-copy-{id}"),
            reply_key: format!("bcp-message-reply-{id}"),
            from: from.to_owned(),
            open: self.state.message_menu.as_deref() == Some(id),
            set_open: Rc::new(move |s: &mut S, open: bool| {
                cb_open(s, BotChatPaneAction::ToggleMessageMenu { id: open.then(|| own_id.clone()) });
            }),
            copy: Rc::new(move |s: &mut S| cb_copy(s, BotChatPaneAction::Copy { text: copied.clone() })),
            reply: Some(Rc::new(move |s: &mut S, ()| cb_reply(s, BotChatPaneAction::Reply { text: quoted.clone() }))),
        };
        message_row(menu, side, content, self.p, self.t)
    }

    /// A message under the quiet line that says who or what sent it.
    fn labelled(&self, key: String, label: &str, message: El) -> El {
        let label = text(label.to_owned(), self.t.small, self.p.text2).min_w(0.0).wrap();
        col().key(key).w_full().min_w(0.0).gap(4.0).child(label).child(message)
    }

    /// A message the Bot has yet to take: faded, with "Queued" and what can be done about it under it.
    pub(super) fn queued(&self, key: String, body: &str, remove: Option<El>) -> El {
        let (p, t) = (self.p, self.t);
        queued_message(key, text(body.to_owned(), t.regular, p.text), remove, p, t)
    }

    /// One row; `None` for one that has nothing to show here.
    pub(super) fn draw(&self, item: &BotTranscriptRow) -> Option<El> {
        let (state, on_action, p, t) = (self.state, self.on_action, self.p, self.t);
        let shown = self.shown_suggestion.as_deref();
        Some(match item {
            BotTranscriptRow::User { id, text: body } => self.message(id, body, "You", Author::Own),
            BotTranscriptRow::Assistant { id, text: body, .. } => self.message(id, body, &state.bot_name, Author::Bot),
            BotTranscriptRow::HandoffResult { id, outcome, signed_in, text: answer, note } => {
                let full = note.as_ref().map_or_else(|| answer.clone(), |note| format!("{answer}\n{note}"));
                let content = handoff_answer(outcome, *signed_in, answer, note, p, t);
                let bubble = own_bubble(content.key(format!("bcp-message-text-{id}")), false, p);
                self.with_menu(id, &full, "You", Author::Own, bubble)
            }
            BotTranscriptRow::BotMessage { id, label, bot_name, text: body } => {
                let message = self.message(&format!("bm-{id}"), body, bot_name, Author::Own);
                self.labelled(format!("bcp-bm-{id}"), label, message)
            }
            BotTranscriptRow::Routine { id, label, text: body } => {
                self.labelled(format!("bcp-routine-{id}"), label, self.message(id, body, "You", Author::Own))
            }
            BotTranscriptRow::BotMessageStatus { id, label, text: body } => {
                let label = text(label.clone(), t.small, p.text2).role("note").min_w(0.0).wrap();
                col()
                    .key(format!("bcp-bms-{id}"))
                    .w_full()
                    .min_w(0.0)
                    .gap(4.0)
                    .child(label)
                    .children(body.as_ref().map(|body| self.prose(&format!("bcp-bms-text-{id}"), body)))
            }
            BotTranscriptRow::Peer { id, direction, peer_name, message_kind, exchange_id } => {
                let view = button(
                    format!("bcp-peer-view-{id}"),
                    "View exchange",
                    Variant::Transparent,
                    Size::Small,
                    false,
                    on_action.clone(),
                    BotChatPaneAction::ViewExchange { exchange_id: exchange_id.clone() },
                    p,
                    t,
                );
                let line = exchange_line(message_kind, direction, peer_name);
                link_note(format!("bcp-peer-{id}"), &line, Some(view), p, t)
            }
            BotTranscriptRow::Recap { id, steps, duration_ms, live } => {
                let recap_state = BotActivityRecapState { choice: state.recap_open.get(id).copied() };
                let props = BotActivityRecapProps {
                    steps,
                    duration_ms: *duration_ms,
                    live: *live,
                    level: state.chat_activity().0,
                    mode: WorkDetailsMode::Standard,
                    retain_details: false,
                    moves: self.hooks.moves,
                };
                let (cb, recap_id) = (on_action.clone(), id.clone());
                let toggled = move |s: &mut S, open: bool| {
                    cb(s, BotChatPaneAction::ToggleRecap { id: recap_id.clone(), open });
                };
                bot_activity_recap(&props, &recap_state, toggled, p, t)
            }
            BotTranscriptRow::McpApps { id, .. } => {
                let apps = self.hooks.connector_apps.get(id).filter(|apps| !apps.is_empty())?;
                col().key(format!("bcp-apps-{id}")).w_full().min_w(0.0).gap(8.0).children(apps.clone())
            }
            BotTranscriptRow::Stopped { id } => stopped_note(format!("bcp-stopped-{id}"), p, t),
            BotTranscriptRow::Queued { id, submission_id, text: body } => {
                let remove = self.remove_queued(submission_id, body);
                self.queued(format!("bcp-queued-{id}"), body, Some(remove))
            }
            BotTranscriptRow::File { id, path, operation } => self.file(id, path, operation),
            BotTranscriptRow::Image { id, name, mime_type, size, data } => {
                self.image(BotSharedImageRef { bot_id: &state.bot_id, id, name, mime_type, size: *size, data })
            }
            BotTranscriptRow::Notice { id, notice } => {
                let line = match notice {
                    BotNoticeKind::SessionReset => "This conversation was reset.",
                    BotNoticeKind::Interrupted => BOT_INTERRUPTED_TEXT,
                };
                quiet_note(format!("bcp-notice-{id}"), line, p, t)
            }
            BotTranscriptRow::Connect { id, card } => {
                connect_card(id, card, state.connect_busy.is_some(), on_action, p, t)
            }
            BotTranscriptRow::Failed { id, retry_text, error_message } => {
                let retry = retry_text.is_some().then(|| {
                    Button::<S>::new(format!("bcp-retry-{id}"), "Retry")
                        .icon(&lucide::ROTATE_CCW)
                        .variant(Variant::Filled)
                        .size(Size::Small)
                        .disabled(state.retrying)
                        .on_press(press(on_action, BotChatPaneAction::Retry { failed_id: id.clone() }))
                        .build(p, t)
                });
                let label = format!("{} couldn’t finish a reply", state.bot_name);
                let key = format!("bcp-failed-{id}");
                failed_turn(key, label, BOT_FAILED_TURN_TEXT.to_owned(), error_message.clone(), retry, p, t)
            }
            BotTranscriptRow::MemoryUpdate { id } => {
                let open = press(on_action, BotChatPaneAction::OpenMemory);
                memory_note(format!("bcp-memory-{id}"), format!("bcp-memory-open-{id}"), open, p, t)
            }
            BotTranscriptRow::RoutineProposal { id, proposal, status, superseded_by, .. } => {
                routine_proposal_view(state, id, proposal, status, superseded_by.as_deref(), shown, on_action, p, t)
            }
            BotTranscriptRow::SkillProposal { id, proposal, status } => {
                skill_proposal_view(state, id, proposal, status, shown, on_action, p, t)
            }
            BotTranscriptRow::LessonProposal { id, lesson, status } => {
                if status == "pending" && shown != Some(id) {
                    let words = lesson.get("lesson").and_then(Value::as_str).unwrap_or("");
                    folded(id, &format!("Lesson: {words}"), on_action, p, t)
                } else {
                    lesson_card(state, id, lesson, status, on_action, p, t)
                }
            }
            BotTranscriptRow::LessonLearned { id, lesson, status } => {
                let line = format!("Learned: {}", json_str(lesson, "lesson").unwrap_or_default());
                let card = BotCard::Learned { lesson_id: json_str(lesson, "lessonId").unwrap_or_default() };
                undo_line(state, id, &line, status == "retired", card, on_action, p, t)
            }
            BotTranscriptRow::MemoryTidy { id, change_id } => {
                let card = BotCard::MemoryTidy { change_id: change_id.clone()? };
                undo_line(state, id, "Tidied memory", false, card, on_action, p, t)
            }
            BotTranscriptRow::SettingsChange { id, change, status } => {
                settings_receipt(state, id, change, status, on_action, p, t)
            }
            BotTranscriptRow::WakeUp { id, wake_up_id, fire_at } => {
                wake_up_row(state, id, wake_up_id, *fire_at, on_action, p, t)
            }
            BotTranscriptRow::ConnectorsLeftOut { id, connectors } => {
                let mut notes = col().key(format!("bcp-connectors-left-out-{id}")).role("note").w_full().min_w(0.0);
                for (i, connector) in connectors.iter().enumerate() {
                    let line = format!("{} was left out of this reply: {}", connector.name, connector.reason);
                    notes = notes.child(receipt(format!("bcp-left-out-{id}-{i}"), None, &line, None, p, t));
                }
                notes
            }
            BotTranscriptRow::RoutineReport { id, report } => {
                let (key, cb) = (format!("bcp-routine-report-open-{id}"), on_action.clone());
                let open = BotChatPaneAction::OpenRoutines;
                let open = button(key, "Routines", Variant::Transparent, Size::Small, false, cb, open, p, t);
                routine_report_card(id, report, vec![open], p, t).w_full()
            }
            BotTranscriptRow::RoutinesSkipped { id, routines, .. } => {
                let count = routines.len();
                let title = format!("{count} {} skipped while paused", if count == 1 { "routine" } else { "routines" });
                let rows = routines.iter().map(|routine| skipped_routine_row(state, id, routine, on_action, p, t));
                let key = format!("bcp-routines-skipped-{id}");
                col().key(key).role("group").label(title).w_full().min_w(0.0).children(rows.collect::<Vec<_>>())
            }
        })
    }

    /// Takes a waiting message back; the keyboard goes to the next one, or to the message box.
    fn remove_queued(&self, submission_id: &str, body: &str) -> El {
        let state = self.state;
        let next = state.snapshot().and_then(|snapshot| {
            let index = snapshot.queued.iter().position(|queued| queued.submission_id == submission_id)?;
            snapshot.queued.get(index + 1).map(|queued| queued.submission_id.clone())
        });
        let (cb, sid) = (self.on_action.clone(), submission_id.to_owned());
        let button = Button::<S>::new(format!("bcp-queued-remove-{submission_id}"), "Remove")
            .disabled(state.removing.contains(submission_id))
            .on_press(move |s: &mut S, tx: &mut Tx| {
                cb(s, BotChatPaneAction::RemoveQueued { submission_id: sid.clone() });
                match &next {
                    Some(next) => tx.focus_when_shown(format!("bcp-queued-remove-{next}"), false),
                    None => tx.focus_when_shown("bcp-composer", false),
                }
            });
        receipt_button(button, "Remove", self.p, self.t).label(format!("Remove queued message: {body}"))
    }

    /// A file the Bot wrote: one button with its name and what happened to it.
    fn file(&self, id: &str, path: &str, operation: &BotFileOperation) -> El {
        let (p, t) = (self.p, self.t);
        let name = file_base_name(path);
        let done = if operation == &BotFileOperation::Edited { "Edited" } else { "Created" };
        let ink = aiden_ui::components::button::look(p, Variant::Filled, false).ink;
        let content = row()
            .min_w(0.0)
            .items_center()
            .gap(8.0)
            .child(icon(&lucide::FILE_TEXT, 16.0).color(ink).a11y_hidden())
            .child(text(name.clone(), t.button, ink).min_w(0.0).truncate())
            .child(text(done.to_owned(), t.button, p.text2).nowrap());
        let chip = Button::<S>::new(format!("bcp-file-{id}"), name.clone())
            .aria_label(format!("Open {name}"))
            .variant(Variant::Filled)
            .size(Size::Medium)
            .content(content)
            .on_press(press(self.on_action, BotChatPaneAction::OpenFile { path: path.to_owned() }))
            .build(p, t)
            .max_w_full();
        row().key(format!("bcp-file-row-{id}")).w_full().min_w(0.0).child(chip)
    }

    /// A picture the Bot shared; it opens in full when it is here.
    fn image(&self, shared: BotSharedImageRef<'_>) -> El {
        let (p, t) = (self.p, self.t);
        let (id, name) = (shared.id, shared.name);
        let key = format!("bcp-image-{id}");
        let resolved = self
            .hooks
            .resolve_shared_image
            .as_ref()
            .and_then(|resolver| resolver(&shared))
            .or_else(|| self.state.shared_images.get(id).cloned());
        let shown = match &resolved {
            Some(image) => picture(key, name, image),
            None if shared.data.is_empty() => {
                return row().w_full().child(picture_tile(key, name, &format!("Image: {name}"), p, t));
            }
            None => picture_tile(key, name, name, p, t),
        };
        let action = BotChatPaneAction::PreviewImage {
            id: id.to_owned(),
            name: name.to_owned(),
            mime_type: shared.mime_type.to_owned(),
            data: shared.data.to_owned(),
        };
        let open = press(self.on_action, action);
        let trigger = row()
            .key(format!("bcp-image-preview-{id}"))
            .role("button")
            .label(format!("Preview {name}"))
            .focusable(true)
            .press_on_return()
            .on_press(open)
            .child(shown);
        row().key(format!("bcp-image-row-{id}")).w_full().min_w(0.0).child(trigger)
    }
}

/// The mark of what the person did with a hand-off.
fn handoff_mark(outcome: &BotHandoffOutcome, signed_in: bool) -> &'static rune::Icon {
    match outcome {
        BotHandoffOutcome::Skipped => &lucide::CIRCLE_SLASH,
        _ if signed_in => &lucide::LOG_IN,
        _ => &lucide::CIRCLE_CHECK,
    }
}

/// What the person did with a hand-off, and the note they gave the Bot.
pub(crate) fn handoff_answer(
    outcome: &BotHandoffOutcome,
    signed_in: bool,
    answer: &str,
    note: &Option<String>,
    p: &Pal,
    t: &Type,
) -> El {
    let mark = icon(handoff_mark(outcome, signed_in), 16.0).color(p.text2).mt(2.0).a11y_hidden();
    let said = text(answer.to_owned(), t.regular, p.text).min_w(0.0).wrap();
    col()
        .min_w(0.0)
        .gap(2.0)
        .child(row().items_start().gap(8.0).min_w(0.0).child(mark).child(said))
        .children(note.as_ref().map(|note| text(note.clone(), t.small, p.text2).min_w(0.0).wrap().ml(24.0)))
}

/// A message that waits its turn: on the right, faded, with "Queued" under it.
pub(crate) fn queued_message(key: String, body: El, remove: Option<El>, p: &Pal, t: &Type) -> El {
    let note =
        row().items_center().gap(8.0).child(text("Queued".to_owned(), t.small, p.text3).nowrap()).children(remove);
    col().key(key).w_full().min_w(0.0).items_end().gap(4.0).child(own_bubble(body, true, p)).child(note)
}

/// "Memory updated", which opens the Bot's Memory.
pub(crate) fn memory_note<S: 'static>(
    key: String,
    button_key: String,
    open: impl Fn(&mut S, &mut Tx) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let open = Button::<S>::new(button_key, "Open").aria_label("Memory updated. Open Memory").on_press(open);
    let open = receipt_button(open, "Open", p, t);
    receipt(key, Some((&aiden_icons::MEMORY_CARD, p.text3)), "Memory updated", Some(open), p, t)
}
