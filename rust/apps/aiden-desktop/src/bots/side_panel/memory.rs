//! A memory the person deleted, while Undo is offered (`useDeferredRemovals`, `bot-memory-page.tsx:314-383`).

use std::time::Duration;

use aiden_feature_bots_pages::memory_page::{BotMemoryEdit, BotMemoryTarget, PendingMemoryDelete};
use rune::Tx;

use crate::app::App;
use crate::bots::panel::BotPanelPart;

/// How long Undo is offered (`UNDO_WINDOW_MS`).
const UNDO_WINDOW_MS: i64 = 6_000;

/// Hides a memory and offers Undo. One delete waits at a time; staging another carries out the first.
pub(in crate::bots) fn stage_delete(app: &mut App, delete: PendingMemoryDelete) {
    flush_delete(app);
    app.bots_ui.side_panel.memory_delete_due = app.now() + UNDO_WINDOW_MS;
    app.bots_ui.memory_page.pending_delete = Some(delete);
}

/// Carries out the staged delete, for the Bot whose memory it was.
pub(crate) fn flush_delete(app: &mut App) {
    let page = &mut app.bots_ui.memory_page;
    let Some(edit) = page.flush_pending_delete() else { return };
    if let BotMemoryEdit::Remove { target, entry_id } = &edit {
        let store = match target {
            BotMemoryTarget::User => &mut page.view.user,
            BotMemoryTarget::Memory => &mut page.view.memory,
        };
        store.entries.retain(|entry| entry.id != *entry_id);
    }
    let input = serde_json::json!({ "botId": page.bot_id, "edit": edit });
    app.services.bots.change_async(&page.bot_id, "bots:memory:edit", input, BotPanelPart::Memory);
}

/// The delete is sent when its time to undo ends, or when the Bot's chat is left.
pub(super) fn poll(app: &mut App, chat_open: bool, tx: &mut Tx) -> bool {
    if app.bots_ui.memory_page.pending_delete.is_none() {
        return false;
    }
    let left = app.bots_ui.side_panel.memory_delete_due - app.now();
    if chat_open && left > 0 {
        tx.wake_after(Duration::from_millis(left.unsigned_abs()));
        return false;
    }
    flush_delete(app);
    true
}
