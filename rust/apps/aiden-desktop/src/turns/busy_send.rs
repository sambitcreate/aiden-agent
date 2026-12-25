//! What a message sent during a reply does (`busyMode` in `composer.tsx`): the person's "Send
//! behavior while busy" setting, unless the send button's menu chose otherwise for this reply.

use aiden_composer_core::submission::BusySendMode;
use aiden_theme::BusySend;

use crate::app::App;

/// The menu choice and the chat it was made in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BusyChoice {
    mode: Option<BusySendMode>,
    chat: String,
}

/// Picks `mode` for the reply running in the open chat.
pub fn choose(app: &mut App, mode: BusySendMode) {
    app.turns.busy_choice = BusyChoice { mode: Some(mode), chat: app.composer_snap.chat_id.clone() };
    app.sync();
}

/// The composer's mode, once it knows its chat and whether a reply runs. A choice ends with the
/// reply (`if (!isGenerating) setBusyChoice(null)`) and when another chat opens.
pub fn sync(app: &mut App) {
    let snap = &mut app.composer_snap;
    let choice = &mut app.turns.busy_choice;
    if !snap.is_generating || choice.chat != snap.chat_id {
        choice.mode = None;
    }
    snap.busy_mode = choice.mode.unwrap_or(match app.appearance.busy_send_behavior {
        BusySend::Queue => BusySendMode::Queue,
        BusySend::Steer => BusySendMode::Steer,
    });
}
