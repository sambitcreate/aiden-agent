//! What a Bot composer does while the Bot is still replying (`busyMode` in `composer.tsx`): a new
//! message waits for the reply to end. Shared by this computer's Bots and a paired computer's.
//!
//! No host can add a message to a Bot's running reply, because each message is bound to its own
//! model choice (`bot-session-service.ts:1327`). So a Bot's box offers Queue alone, whatever
//! Settings → Appearance → Send behavior while busy says.

use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::{Pal, Type};
use rune::{El, TextEdit, Tx};

use crate::chat_pane::BotChatPaneState;
use crate::remote_bot_chat_view::RemoteBotChatViewState;

impl BotChatPaneState {
    /// No words and no files: the composer has nothing to send.
    pub fn nothing_to_send(&self) -> bool {
        self.draft.trim().is_empty() && self.attached_photos == 0 && self.attachments.is_empty()
    }

    /// Escape in the message box ends the reply (`escapeStopsGeneration` as the Bot chat mounts it):
    /// only from an empty box, and not while a hand-off card waits for its answer.
    pub(crate) fn escape_stops(&self) -> bool {
        self.is_running() && self.handoff().is_none() && self.nothing_to_send()
    }
}

impl RemoteBotChatViewState {
    /// No words and no files: the composer has nothing to send.
    pub fn nothing_to_send(&self) -> bool {
        self.draft.trim().is_empty() && self.attachments.is_empty()
    }

    /// [`BotChatPaneState::escape_stops`] for a paired computer's Bot.
    pub(crate) fn escape_stops(&self) -> bool {
        self.running() && self.handoff().is_none() && self.nothing_to_send()
    }
}

/// What is in the message box right now, also words the chat has not been told about yet.
pub(crate) fn box_is_empty(edit: &TextEdit) -> bool {
    !edit.is_composing() && edit.text.trim().is_empty()
}

/// The button that sends while the Bot replies. `prefix` starts its key.
pub(crate) fn queue_button<S: 'static>(
    prefix: &str,
    can_send: bool,
    on_press: impl Fn(&mut S) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    Button::<S>::new(format!("{prefix}-busy-send"), "Queue")
        .aria_label("Queue message")
        .variant(Variant::Accent)
        .size(Size::Small)
        .disabled(!can_send)
        .on_press(move |s: &mut S, _tx: &mut Tx| on_press(s))
        .build(p, t)
}
