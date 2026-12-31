//! `BtwCard` (`renderer/components/btw-card.tsx`): the ephemeral `/btw` side-question card docked
//! above the composer.

use aiden_extensions::btw_shared::{BTW_QUESTION_CODE_POINTS, BtwEventPayload, BtwEventV1, BtwTerminalStatus};
use aiden_icons::lucide;
use aiden_kernel::composer_keys::{ComposerKeyAction, ComposerKeys, ComposerPress, insert_newline};
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::field::scrolling_field;
use aiden_ui::components::text::{BadgeColor, badge};
use aiden_ui::{Pal, Type};
use rune::{El, Key, KeyEvent, LiveRegion, TextEdit, Tx, col, el, icon, row, text, text_input};

use super::shadows;

/// The side-question card's key.
pub const BTW_CARD_KEY: &str = "btw-card";
/// The cancel button's key.
pub const BTW_CANCEL_KEY: &str = "btw-card-cancel";
/// The clear-history button's key.
pub const BTW_CLEAR_KEY: &str = "btw-card-clear";
/// The close button's key.
pub const BTW_CLOSE_KEY: &str = "btw-card-close";
/// The follow-up input's key.
pub const BTW_INPUT_KEY: &str = "btw-card-input";
/// The follow-up send button's key.
pub const BTW_SEND_KEY: &str = "btw-card-send";

/// `BtwCardStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BtwCardStatus {
    /// Receipt has not arrived yet (cancel/close disabled).
    Starting,
    /// Streaming answer.
    Running,
    /// Answer completed.
    Completed,
    /// Answer failed.
    Failed,
    /// Answer cancelled.
    Cancelled,
}

/// `BtwCardView`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BtwCardView {
    /// Request id (or `"pending"` while starting).
    pub request_id: String,
    /// Side question text.
    pub question: String,
    /// Streamed or final answer text.
    pub answer: String,
    /// Lifecycle status.
    pub status: BtwCardStatus,
    /// Optional error message.
    pub message: Option<String>,
    /// Whether this chat has completed BTW history.
    pub has_history: bool,
    /// Whether older chat context was trimmed.
    pub context_trimmed: bool,
}

/// `BtwLiveView`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BtwLiveView {
    /// Rendered card view.
    pub view: BtwCardView,
    /// Last applied event sequence (`-1` for optimistic starting view).
    pub sequence: i64,
}

/// `reduceBtwView`.
pub fn reduce_btw_view(current: Option<BtwLiveView>, event: &BtwEventV1) -> Option<BtwLiveView> {
    let seq = event.sequence as i64;
    if let BtwEventPayload::Started { question, has_history, context_trimmed } = &event.payload {
        return Some(BtwLiveView {
            view: BtwCardView {
                request_id: event.request_id.clone(),
                question: question.clone(),
                answer: String::new(),
                status: BtwCardStatus::Running,
                message: None,
                has_history: *has_history,
                context_trimmed: *context_trimmed,
            },
            sequence: seq,
        });
    }
    let mut cur = current?;
    if cur.view.request_id != event.request_id || seq <= cur.sequence {
        return Some(cur);
    }
    match &event.payload {
        BtwEventPayload::Started { .. } => unreachable!(),
        BtwEventPayload::Delta { delta } => {
            cur.view.answer.push_str(delta);
            cur.sequence = seq;
            Some(cur)
        }
        BtwEventPayload::Reset => {
            cur.view.answer.clear();
            cur.sequence = seq;
            Some(cur)
        }
        BtwEventPayload::Terminal { status, answer, message, context_trimmed } => {
            if let Some(ans) = answer {
                cur.view.answer = ans.clone();
            }
            cur.view.message = message.clone();
            cur.view.status = match status {
                BtwTerminalStatus::Completed => BtwCardStatus::Completed,
                BtwTerminalStatus::Failed => BtwCardStatus::Failed,
                BtwTerminalStatus::Cancelled => BtwCardStatus::Cancelled,
            };
            cur.view.context_trimmed = *context_trimmed;
            cur.view.has_history = *status == BtwTerminalStatus::Completed || cur.view.has_history;
            cur.sequence = seq;
            Some(cur)
        }
        BtwEventPayload::Cleared => None,
    }
}

/// Host callbacks for [`btw_card`].
pub trait BtwCardHost {
    /// Follow-up editor state.
    fn btw_draft(&self) -> &TextEdit;
    /// Mutable follow-up editor state.
    fn btw_draft_mut(&mut self) -> &mut TextEdit;
    /// Dispatches a follow-up side question. Returning `Err(msg)` restores the draft and shows a toast.
    fn btw_ask(&mut self, question: String) -> Result<(), String>;
    /// Cancels the active side question.
    fn btw_cancel(&mut self);
    /// Clears side-question history for the chat.
    fn btw_clear(&mut self);
    /// Closes the side-question card.
    fn btw_close(&mut self);
    /// The keys that send and break the line, as the person set them.
    fn btw_keys(&self) -> ComposerKeys;
    /// Reports an error toast when a follow-up send is refused.
    fn btw_toast_error(&mut self, message: &str);
}

/// Computes the `/btw` slash-command block reason for a chat surface (`chat-pane.tsx`).
pub fn btw_slash_blocked_reason(
    is_ordinary_chat: bool,
    has_messages: bool,
    is_assistant_workspace: bool,
) -> Option<&'static str> {
    if !is_ordinary_chat || is_assistant_workspace {
        return Some("Side questions are currently available only in ordinary chats in Aiden Agent.");
    }
    if !has_messages {
        return Some("Send the first message before asking a side question.");
    }
    None
}

/// Does what a press means. A side question has one way to send, so both send keys ask it.
fn run_press(host: &mut dyn BtwCardHost, press: ComposerPress, running: bool) -> bool {
    match press {
        ComposerPress::Pass => return false,
        ComposerPress::Unclaimed | ComposerPress::Repeat => {}
        ComposerPress::Act(ComposerKeyAction::Submit | ComposerKeyAction::SubmitAlternate) => {
            submit_followup(host, running);
        }
        ComposerPress::Act(ComposerKeyAction::Newline) => insert_newline(host.btw_draft_mut()),
    }
    true
}

fn submit_followup(host: &mut dyn BtwCardHost, running: bool) {
    if running {
        return;
    }
    let trimmed = host.btw_draft().text.trim().to_owned();
    let question: String = trimmed.chars().take(BTW_QUESTION_CODE_POINTS).collect();
    if question.is_empty() {
        return;
    }
    *host.btw_draft_mut() = TextEdit::new("");
    if let Err(err) = host.btw_ask(question.clone()) {
        if host.btw_draft().text.is_empty() {
            *host.btw_draft_mut() = TextEdit::new(&question);
        }
        let msg = if err.is_empty() { "Couldn't ask the side question." } else { err.as_str() };
        host.btw_toast_error(msg);
    }
}

/// Renders the docked ephemeral side-question card (`BtwCard`).
pub fn btw_card<H: BtwCardHost + 'static>(view: &BtwCardView, draft: &TextEdit, p: &Pal, t: &Type) -> El {
    let running = matches!(view.status, BtwCardStatus::Starting | BtwCardStatus::Running);
    let starting = view.status == BtwCardStatus::Starting;
    let response = if !view.answer.is_empty() {
        view.answer.as_str()
    } else if let Some(msg) = view.message.as_deref().filter(|m| !m.is_empty()) {
        msg
    } else if running {
        "Thinking alongside this chat…"
    } else {
        "No answer was returned."
    };

    let mut actions = row().items_center().gap(4.0);
    if running {
        actions = actions.child(
            Button::<H>::new(BTW_CANCEL_KEY, "Cancel side question")
                .variant(Variant::Transparent)
                .aria_label("Cancel side question")
                .content(icon(&lucide::CIRCLE_STOP, 16.0).color(p.text2))
                .disabled(starting)
                .on_press(|h: &mut H, _tx: &mut Tx| h.btw_cancel())
                .build(p, t),
        );
    } else if view.has_history {
        actions = actions.child(
            Button::<H>::new(BTW_CLEAR_KEY, "Clear side-question history")
                .variant(Variant::Transparent)
                .aria_label("Clear side-question history")
                .content(icon(&lucide::TRASH_2, 16.0).color(p.text2))
                .on_press(|h: &mut H, _tx: &mut Tx| h.btw_clear())
                .build(p, t),
        );
    }
    actions = actions.child(
        Button::<H>::new(BTW_CLOSE_KEY, "Close side question")
            .variant(Variant::Transparent)
            .aria_label("Close side question")
            .content(icon(&lucide::X, 16.0).color(p.text2))
            .disabled(starting)
            .on_press(|h: &mut H, _tx: &mut Tx| h.btw_close())
            .build(p, t),
    );

    let header = row()
        .w_full()
        .items_center()
        .gap(8.0)
        .px(16.0)
        .py(12.0)
        .child(
            row()
                .w(28.0)
                .h(28.0)
                .items_center()
                .justify_center()
                .radius(RADII.control)
                .fill(p.control)
                .child(icon(&lucide::SPARKLES, 14.0).color(p.text2)),
        )
        .child(text("Side question").font(t.strong).color(p.text))
        .child(badge("Ephemeral", BadgeColor::Gray, true, p, t))
        .child(row().grow(1.0))
        .child(actions);

    let mut body = col()
        .w_full()
        .max_h(288.0)
        .scroll(rune::ScrollSpec::default())
        .px(16.0)
        .py(12.0)
        .gap(12.0)
        .child(
            row()
                .w_full()
                .radius(RADII.card)
                .fill(p.well)
                .px(12.0)
                .py(8.0)
                .child(text(view.question.clone()).font(t.regular).color(p.text2).wrap()),
        )
        .child(
            col().w_full().live_region(LiveRegion::Polite).child(text(response).font(t.regular).color(p.text).wrap()),
        );
    if view.context_trimmed {
        body =
            body.child(text("Older chat context was trimmed to fit this model.").font(t.small).color(p.text2).wrap());
    }

    let placeholder = if running { "Wait for this answer…" } else { "Ask a follow-up" };
    let send_disabled = running || draft.text.trim().is_empty();
    let input = text_input(draft, t.button)
        .key(BTW_INPUT_KEY)
        .label("Ask a follow-up side question")
        .placeholder(placeholder, p.text2)
        .color(p.text)
        .min_h(28.0)
        .py(4.0)
        .on_edit(|h: &mut H| h.btw_draft_mut())
        .on_input_key(move |h: &mut H, ev: &KeyEvent, tx: &mut Tx| {
            let press = h.btw_keys().press(ev, tx);
            run_press(h, press, running)
        })
        .on_submit(move |h: &mut H, _tx: &mut Tx| {
            let press = h.btw_keys().plain_return();
            let _ = run_press(h, press, running);
        })
        .on_key_preview(move |h: &mut H, ev: &KeyEvent, _tx: &mut Tx| {
            let close = ev.key == Key::Escape && !h.btw_draft().is_composing();
            if close {
                h.btw_close();
            }
            close
        });

    let send_btn = Button::<H>::new(BTW_SEND_KEY, "Ask follow-up side question")
        .variant(Variant::Accent)
        .aria_label("Ask follow-up side question")
        .size(Size::Small)
        .icon(&lucide::ARROW_UP)
        .icon_only()
        .disabled(send_disabled)
        .on_press(move |h: &mut H, _tx: &mut Tx| submit_followup(h, running))
        .build(p, t);

    let footer = col()
        .w_full()
        .px(12.0)
        .py(10.0)
        .gap(8.0)
        .child(
            row()
                .w_full()
                .items_end()
                .gap(8.0)
                .radius(RADII.card)
                .fill(p.input)
                .px(12.0)
                .py(8.0)
                .child(scrolling_field("btw-card-input-scroll", input).max_h(96.0).grow(1.0).min_w(0.0))
                .child(send_btn),
        )
        .child(
            text("Uses this chat as read-only context. Questions and answers are not added to the transcript.")
                .font(t.small)
                .color(p.text2)
                .wrap(),
        );

    let sep = || el().w_full().h(1.0).fill(p.separator);

    shadows(
        col()
            .key(BTW_CARD_KEY)
            .role("region")
            .label("Side question")
            .w_full()
            .radius(RADII.popover)
            .fill(p.popover)
            // The corners clip inside the surface: Rune clips an element's own shadow with it.
            .child(
                col()
                    .w_full()
                    .clip_rounded(RADII.popover)
                    .child(header)
                    .child(sep())
                    .child(body)
                    .child(sep())
                    .child(footer),
            ),
        p.elevation.popover,
    )
}
