//! The rows of a paired Bot's conversation. They look like a local Bot's
//! (`BotTranscriptEntry` in `renderer/main/bots/bot-chat-pane.tsx`); what can be done with them
//! goes through the Bot's own computer.

use std::rc::Rc;

use aiden_icons::lucide;
use aiden_ui::components::bot_cards::suggestion_card;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::{Pal, Type};
use rune::{El, col, el, row};
use serde_json::Value;

use super::find::Find;
use super::view::{Cb, press};
use super::{RemoteBotChatAction, RemoteBotChatHooks, RemoteBotChatViewState, RemoteBotOperation};
use crate::chat_pane::{BOT_FAILED_TURN_TEXT, BOT_INTERRUPTED_TEXT, json_str};
use crate::chat_pane_view::cards::{connect_ask, connect_settled, failed_turn, plugin_name, stopped_note};
use crate::chat_pane_view::rows::{memory_note, queued_message};
use crate::look::asks::lines;
use crate::look::{
    Author, MessageMenu, exchange_line, link_note, message_row, own_bubble, picture, picture_tile, quiet_note, receipt,
    receipt_button, words,
};
use crate::running_routines::routine_report_card;
use crate::transcript_rows::BotTranscriptRow;
use crate::turns::BotNoticeKind;

/// What every row is drawn with.
pub(super) struct Rows<'a, S> {
    pub(super) state: &'a RemoteBotChatViewState,
    pub(super) hooks: &'a RemoteBotChatHooks<'a>,
    pub(super) find: &'a Find,
    pub(super) on_action: &'a Cb<S>,
    pub(super) p: &'a Pal,
    pub(super) t: &'a Type,
}

impl<S: 'static> Rows<'_, S> {
    /// What was said: an own message in its bubble, the Bot's as plain prose, with its matches.
    fn body(&self, id: &str, body: &str, side: Author) -> El {
        let (p, t) = (self.p, self.t);
        let key = format!("rb-{id}");
        let plain = || words(body, t.regular, p.text);
        match side {
            Author::Own => own_bubble(self.find.paint(id, plain(), p), false, p).key(key),
            Author::Bot => {
                let prose = match &self.hooks.render_markdown {
                    Some(render) => render(&key, body, p, t),
                    None => plain().w_full().min_w(0.0).wrap(),
                };
                col().key(key).w_full().min_w(0.0).child(self.find.paint(id, prose, p))
            }
        }
    }

    /// A message with its Copy and Reply menu.
    fn message(&self, id: &str, body: &str, from: &str, side: Author) -> El {
        self.with_menu(id, body, from, side, self.body(id, body, side))
    }

    fn with_menu(&self, id: &str, body: &str, from: &str, side: Author, content: El) -> El {
        let (cb_open, cb_copy, cb_reply) = (self.on_action.clone(), self.on_action.clone(), self.on_action.clone());
        let (own_id, copied, quoted) = (id.to_owned(), body.to_owned(), body.to_owned());
        let menu = MessageMenu {
            row_key: format!("rb-message-{id}"),
            trigger_key: format!("rb-message-actions-{id}"),
            menu_key: format!("rb-message-menu-{id}"),
            copy_key: format!("rb-message-copy-{id}"),
            reply_key: format!("rb-message-reply-{id}"),
            from: from.to_owned(),
            open: self.state.message_menu.as_deref() == Some(id),
            set_open: Rc::new(move |s: &mut S, open: bool| {
                cb_open(s, RemoteBotChatAction::MessageMenuToggle { id: open.then(|| own_id.clone()) });
            }),
            copy: Rc::new(move |s: &mut S| cb_copy(s, RemoteBotChatAction::Copy { text: copied.clone() })),
            reply: Some(Rc::new(move |s: &mut S, ()| cb_reply(s, RemoteBotChatAction::Reply { text: quoted.clone() }))),
        };
        message_row(menu, side, content, self.p, self.t)
    }

    /// One row; `None` for a kind that a paired host never sends (recaps, files and suggestions of
    /// this computer's own Bots).
    pub(super) fn draw(&self, item: &BotTranscriptRow) -> Option<El> {
        let (state, on_action, p, t) = (self.state, self.on_action, self.p, self.t);
        Some(match item {
            BotTranscriptRow::User { id, text } => self.message(&format!("u-{id}"), text, "You", Author::Own),
            BotTranscriptRow::Assistant { id, text, streaming } => {
                let id = format!("a-{id}");
                if *streaming {
                    self.body(&id, text, Author::Bot)
                } else {
                    self.message(&id, text, &state.bot_name, Author::Bot)
                }
            }
            BotTranscriptRow::Recap { id, steps, .. } => {
                let summary = if steps.len() == 1 {
                    steps[0].label.clone()
                } else {
                    let labels: Vec<&str> = steps.iter().map(|s| s.label.as_str()).collect();
                    format!("{} steps · {}", steps.len(), labels.join(", "))
                };
                let line = words(summary, t.small, p.text3).w_full().min_w(0.0).wrap();
                el().key(format!("rb-recap-{id}")).role("note").w_full().min_w(0.0).child(line)
            }
            BotTranscriptRow::Peer { id, direction, peer_name, message_kind, .. } => {
                let line = exchange_line(message_kind, direction, peer_name);
                link_note(format!("rb-peer-{id}"), &line, None, p, t).role("note")
            }
            BotTranscriptRow::Routine { id, label, text } => {
                let id = format!("routine-{id}");
                let label = words(label.clone(), t.small, p.text2).min_w(0.0).wrap();
                let bubble = own_bubble(words(text.clone(), t.regular, p.text), false, p);
                let row = col()
                    .key(format!("rb-{id}"))
                    .w_full()
                    .min_w(0.0)
                    .gap(4.0)
                    .child(label)
                    .child(self.with_menu(&id, text, "You", Author::Own, bubble));
                self.find.paint(&id, row, p)
            }
            BotTranscriptRow::Queued { id, submission_id, text } => {
                let remove = state.offers_queue().then(|| {
                    let action = RemoteBotChatAction::RemoveQueued { submission_id: submission_id.clone() };
                    let button = Button::<S>::new(format!("rb-queued-remove-{submission_id}"), "Remove")
                        .disabled(state.removing_queued.contains(submission_id))
                        .on_press(press(on_action, action));
                    receipt_button(button, "Remove", p, t).label(format!("Remove queued message: {text}"))
                });
                queued_message(format!("rb-queued-{id}"), words(text.clone(), t.regular, p.text), remove, p, t)
            }
            BotTranscriptRow::Failed { id, retry_text, error_message } => {
                let retry = retry_text.as_ref().map(|text| {
                    let action = RemoteBotChatAction::RetryFailed { failed_id: id.clone(), text: text.clone() };
                    Button::<S>::new(format!("rb-retry-{id}"), "Retry")
                        .icon(&lucide::ROTATE_CCW)
                        .variant(Variant::Filled)
                        .size(Size::Small)
                        .on_press(press(on_action, action))
                        .build(p, t)
                });
                let label = format!("{} couldn’t finish a reply", state.bot_name);
                let title = BOT_FAILED_TURN_TEXT.to_owned();
                failed_turn(format!("rb-f-{id}"), label, title, error_message.clone(), retry, p, t)
            }
            BotTranscriptRow::Image { id, name, data, .. } => {
                let key = format!("rb-img-{id}");
                let shown = match state.shared_images.get(id) {
                    Some(image) => picture(key, name, image),
                    None if data.is_empty() => picture_tile(key, name, &format!("Image: {name}"), p, t),
                    None => picture_tile(key, name, name, p, t),
                };
                row().key(format!("rb-img-row-{id}")).w_full().min_w(0.0).child(shown)
            }
            BotTranscriptRow::MemoryUpdate { id } => {
                let open = press(on_action, RemoteBotChatAction::OpenMemory);
                memory_note(format!("rb-memory-{id}"), format!("rb-mem-{id}"), open, p, t)
            }
            BotTranscriptRow::RoutineProposal { id, proposal, status, .. } => self.proposal(id, proposal, status)?,
            BotTranscriptRow::Connect { id, card } => self.connect(id, card),
            BotTranscriptRow::Stopped { id } => stopped_note(format!("rb-stopped-{id}"), p, t).role("note"),
            BotTranscriptRow::HandoffResult { id, outcome, signed_in, text, note } => {
                let id = format!("handoff-result-{id}");
                let full = note.as_ref().map_or_else(|| text.clone(), |note| format!("{text}\n{note}"));
                let answer = crate::chat_pane_view::rows::handoff_answer(outcome, *signed_in, text, note, p, t);
                let bubble = own_bubble(answer.key(format!("rb-{id}")), false, p);
                self.with_menu(&id, &full, "You", Author::Own, bubble)
            }
            BotTranscriptRow::Notice { id, notice } => {
                let line = match notice {
                    BotNoticeKind::SessionReset => "This conversation was reset.",
                    BotNoticeKind::Interrupted => BOT_INTERRUPTED_TEXT,
                };
                quiet_note(format!("rb-notice-{id}"), line, p, t)
            }
            BotTranscriptRow::RoutineReport { id, report } => {
                routine_report_card(id, report, Vec::new(), p, t).w_full()
            }
            _ => return None,
        })
    }

    /// A routine the Bot offers; it is made on the Bot's own computer.
    fn proposal(&self, id: &str, proposal: &Value, status: &str) -> Option<El> {
        let (state, p, t) = (self.state, self.p, self.t);
        let said = |field: &str| json_str(proposal, field).unwrap_or_default();
        let (proposal_id, name, when) = (said("proposalId"), said("name"), said("label"));
        let status = state.proposal_receipts.get(&proposal_id).map_or(status, |receipt| receipt.status.as_str());
        let done = |line: String| Some(receipt(format!("rb-receipt-{id}"), None, &line, None, p, t));
        match status {
            "accepted" => return done(format!("Added {name} · {when}")),
            "dismissed" => return done(format!("Not added: {name}")),
            "pending" => {}
            _ => return None,
        }
        let answer = |decision: &str| {
            let action = RemoteBotChatAction::RespondProposal {
                proposal_id: proposal_id.clone(),
                decision: decision.to_owned(),
            };
            press(self.on_action, action)
        };
        Some(suggestion_card(
            &format!("rb-proposal-{id}"),
            &format!("Routine suggestion: {name}"),
            &lucide::CALENDAR_CLOCK,
            "Add a routine?",
            Some(lines([(format!("{name} · {when}"), p.text), (said("prompt"), p.text2)], t)),
            state.proposal_busy.contains(&proposal_id),
            false,
            answer("accept"),
            answer("dismiss"),
            p,
            t,
        ))
    }

    /// A connection the Bot asked for: it is made on the Bot's own computer.
    fn connect(&self, id: &str, card: &Value) -> El {
        let (state, p, t) = (self.state, self.p, self.t);
        let plugin_id = json_str(card, "pluginId").unwrap_or_default();
        let (key, name) = (format!("rb-connect-{id}"), plugin_name(&plugin_id));
        if let Some(settled @ ("connected" | "dismissed")) = json_str(card, "status").as_deref() {
            return connect_settled(key, name, settled == "connected", p, t);
        }
        let connect = Button::<S>::new(format!("rb-connect-btn-{id}"), format!("Finish on {}", state.host_name))
            .aria_label(format!("Connect {name}"))
            .variant(Variant::Accent)
            .size(Size::Small)
            .disabled(state.is_busy(RemoteBotOperation::Connect))
            .on_press(press(self.on_action, RemoteBotChatAction::Connect { plugin_id }))
            .build(p, t);
        connect_ask(key, &name, json_str(card, "reason").unwrap_or_default(), vec![connect], p, t)
    }

    /// The messages just sent, until the host's own rows take their place.
    pub(super) fn pending(&self) -> Vec<El> {
        let (p, t) = (self.p, self.t);
        let mut out = Vec::new();
        for send in &self.state.pending_sends {
            let text = words(send.text.clone(), t.regular, p.text);
            out.push(if send.queued {
                queued_message(format!("rb-pending-queued-{}", send.request_id), text, None, p, t)
            } else {
                let id = format!("pending-{}", send.request_id);
                let message = self.with_menu(&id, &send.text, "You", Author::Own, own_bubble(text, false, p));
                col().key(format!("rb-pending-send-{}", send.request_id)).w_full().min_w(0.0).child(message)
            });
        }
        out
    }
}
