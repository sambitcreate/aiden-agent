//! Review comments and quotes on their way into the next message (`reviewCommentDelivery`,
//! `textQuoteDelivery`), and the ones each chat keeps while another chat is open.

use std::collections::HashMap;

use aiden_composer_core::draft_store::DraftChips;
use aiden_composer_core::review_comments::{REVIEW_COMMENT_UNAVAILABLE, ReviewComment};
use aiden_composer_core::text_quotes::{TEXT_QUOTE_UNAVAILABLE, TextQuoteInput};
use aiden_feature_composer::grab::GrabReceipt;
use aiden_kernel::Slot;
use aiden_shell_core::route::Route;
use rune::Tx;

use crate::app::{App, ToastKind};

/// The chips of the chats the person left, by the chat that owns the draft. Nothing draws from it.
/// They are saved with the words of their chat ([`super::drafts`]).
#[derive(Default)]
pub(super) struct Aside(HashMap<String, DraftChips>);

pub(super) static ASIDE: Slot<Aside> = Slot::new_untracked_mut();

/// The message box a comment or a quote is for. Only the one on screen takes it.
#[derive(Debug, Clone, Copy)]
pub enum Recipient<'a> {
    /// `capture(workspaceId)`: the open chat works in this workspace.
    Workspace(&'a str),
    /// `captureByChat(chatId)`: this chat, or this new one, is open.
    Chat(&'a str),
}

/// Adds `comment` to the next message. `false` when no message box can take it now, which the
/// person is told: the comment is still theirs to keep.
pub fn add_review_comment(app: &mut App, to: Recipient<'_>, comment: ReviewComment, tx: &mut Tx) -> bool {
    let open = takes_chips(app, to);
    let receipt = aiden_feature_composer::review_comments::receive_review_comment(&mut app.composer, comment, open);
    settle(app, receipt, REVIEW_COMMENT_UNAVAILABLE, tx)
}

/// Adds a quote to the next message and moves the keyboard there. `false` when no message box can
/// take it now, which the person is told.
pub fn add_quote(app: &mut App, to: Recipient<'_>, quote: TextQuoteInput, tx: &mut Tx) -> bool {
    let open = takes_chips(app, to);
    let id = app.env.ids.uuid();
    let receipt = aiden_feature_composer::quotes::receive_quote(&mut app.composer, quote, &id, open);
    settle(app, receipt, TEXT_QUOTE_UNAVAILABLE, tx)
}

fn settle(app: &mut App, receipt: GrabReceipt, unavailable: &str, tx: &mut Tx) -> bool {
    if !receipt.delivered {
        app.toast_now(ToastKind::Info, unavailable, None);
    } else if let Some(refusal) = &receipt.toast {
        app.toast_now(ToastKind::Info, refusal, None);
    }
    if receipt.focus {
        tx.focus(crate::view::COMPOSER_INPUT_KEY, false);
    }
    app.sync();
    receipt.delivered
}

/// The message box of `to` is on screen and the person can type in it.
fn takes_chips(app: &App, to: Recipient<'_>) -> bool {
    let is_open = match to {
        Recipient::Chat(id) => !id.is_empty() && crate::remote_chat::background::draft_owner(app) == id,
        Recipient::Workspace(id) => {
            !id.is_empty()
                && crate::peers::active_peer_route(app).is_none()
                && crate::workspaces::effective_composer_workspace_id(app).as_deref() == Some(id)
        }
    };
    let on_page =
        crate::peers::active_peer_route(app).is_some() || matches!(app.route(), Route::Home | Route::Chat { .. });
    is_open
        && on_page
        && !crate::bots::message_boxes::on_screen(app)
        && crate::browser_grab::composer_available(app)
        && !app.composer_dictation.is_textbox_readonly()
        && !app.worktree_sends.sends.contains_key(&app.composer_chat_id().to_ascii_lowercase())
}

/// The open message box holds something its chat would lose: words, attachments or chips.
pub(crate) fn box_holds_something(app: &App) -> bool {
    let composer = &app.composer;
    !composer.edit.text.trim().is_empty() || !composer.attachments.is_empty() || !composer.chips.is_empty()
}

/// The chips of the chat `owner`, which the person left, that wait for its next message.
pub(crate) fn kept_for<'a>(app: &'a App, owner: &str) -> Option<&'a DraftChips> {
    app.kernel.slots.peek(&ASIDE)?.0.get(owner)
}

/// Drops the chips, and files not read yet, of every chat the person left that is `gone`.
pub(crate) fn forget(app: &mut App, gone: impl Fn(&str) -> bool) {
    super::drafts::forget_waiting(app, &gone);
    if let Some(Aside(aside)) = app.kernel.slots.get_mut(&ASIDE) {
        aside.retain(|owner, _| !gone(owner));
    }
}

/// `<Composer key={chatId}>`: `previous` keeps its chips, unless it is gone, and `owner` gets its
/// own back.
pub(super) fn key_to_chat(app: &mut App, previous: &str, owner: &str, kept: bool) {
    app.composer.chip_popover.close();
    let leaving = std::mem::take(&mut app.composer.chips);
    let Some(Aside(aside)) = app.kernel.slots.get_mut(&ASIDE) else { return };
    if kept && !leaving.is_empty() {
        aside.insert(previous.to_owned(), leaving);
    } else {
        aside.remove(previous);
    }
    app.composer.chips = aside.remove(owner).unwrap_or_default();
}

/// Gives `chat_id` the chips of a message back that was not sent: in its message box, or in its
/// draft while another chat is open.
pub(crate) fn give_back(app: &mut App, chat_id: &str, sent: &DraftChips) {
    if sent.is_empty() {
        return;
    }
    if app.composer_owner == chat_id {
        app.composer.chips.give_back(sent);
    } else if let Some(Aside(aside)) = app.kernel.slots.get_mut(&ASIDE) {
        aside.entry(chat_id.to_owned()).or_default().give_back(sent);
        // The chat has a draft again.
        app.composer_drafts.entry(chat_id.to_owned()).or_default();
    }
}
