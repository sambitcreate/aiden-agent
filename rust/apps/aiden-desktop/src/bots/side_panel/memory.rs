//! The memories the person deleted, while Undo is offered (`useDeferredRemovals`,
//! `bot-memory-page.tsx:314-383`). Each leaves the list at once, waits for its own Undo to end, and
//! is sent then or when the Bot's chat is left.

use std::time::Duration;

use aiden_bots::memory::types::{BotMemoryEdit as StoredEdit, BotMemoryEditInput, BotMemoryTarget as StoredTarget};
use aiden_feature_bots_pages::memory_page::{BotMemoryEdit, BotMemoryTarget, PendingMemoryDelete};
use aiden_ui::toast::{ToastAction, ToastId, ToastSpec};
use rune::Tx;

use crate::app::{App, toast_height};

/// How long Undo is offered (`UNDO_WINDOW_MS`).
const UNDO_WINDOW_MS: f64 = 6_000.0;
const UNDO_ACTION_PREFIX: &str = "bot-memory-undo:";

fn undo_action(target: BotMemoryTarget, entry_id: &str) -> String {
    let group = match target {
        BotMemoryTarget::User => "user",
        BotMemoryTarget::Memory => "memory",
    };
    format!("{UNDO_ACTION_PREFIX}{group}:{entry_id}")
}

/// Hides a memory and offers Undo.
pub(in crate::bots) fn stage_delete(app: &mut App, target: BotMemoryTarget, entry_id: String) {
    let action = ToastAction { label: "Undo".to_owned(), id: undo_action(target, &entry_id) };
    let spec = ToastSpec {
        title: "Deleted from memory".to_owned(),
        action: Some(action),
        duration_ms: Some(UNDO_WINDOW_MS),
        ..ToastSpec::default()
    };
    let now = app.now() as f64;
    let undo = app.toasts.push(spec, toast_height(false), now);
    app.bots_ui.memory_page.pending_deletes.push(PendingMemoryDelete { target, entry_id, undo: Some(undo) });
}

/// Undo on a delete's toast. Returns whether the toast was one of these.
pub(crate) fn toast_action(app: &mut App, action: &str) -> bool {
    if !action.starts_with(UNDO_ACTION_PREFIX) {
        return false;
    }
    app.bots_ui
        .memory_page
        .pending_deletes
        .retain(|delete| delete.undo.is_none() || undo_action(delete.target, &delete.entry_id) != action);
    app.sync();
    true
}

/// Sends the deletes `due` picks by their toast, for the Bot whose memories they were.
fn send(app: &mut App, due: impl Fn(ToastId) -> bool) -> bool {
    let now = app.now() as f64;
    let sent = app.bots_ui.memory_page.take_due_deletes(due);
    let any = !sent.is_empty();
    for (toast, edit) in sent {
        app.toasts.dismiss(toast, now);
        app.services.bots.remove_memory_async(&app.bots_ui.memory_page.bot_id, edit);
    }
    any
}

/// The Bot's chat was left: nothing waits any longer.
pub(crate) fn send_deletes(app: &mut App) {
    send(app, |_| true);
}

/// Erasing everything, or deleting the Bot, supersedes the deletes still waiting.
pub(in crate::bots) fn drop_deletes(app: &mut App) {
    let now = app.now() as f64;
    for delete in std::mem::take(&mut app.bots_ui.memory_page.pending_deletes) {
        if let Some(toast) = delete.undo {
            app.toasts.dismiss(toast, now);
        }
    }
}

/// A delete was answered: the entry is gone, or back with why it could not be deleted.
pub(in crate::bots) fn settle_delete(app: &mut App, edit: &BotMemoryEdit, result: Result<(), String>, shown: bool) {
    let BotMemoryEdit::Remove { target, entry_id } = edit else { return };
    if shown {
        let page = &mut app.bots_ui.memory_page;
        page.unhide(*target, entry_id);
        if result.is_ok() {
            let store = match target {
                BotMemoryTarget::User => &mut page.view.user,
                BotMemoryTarget::Memory => &mut page.view.memory,
            };
            store.entries.retain(|entry| entry.id != *entry_id);
        }
    }
    if let Err(error) = result {
        app.toast_error_now(&error, None);
    }
}

/// A delete is sent when its Undo goes, or when the Bot's chat is left.
pub(super) fn poll(app: &mut App, chat_open: bool, tx: &mut Tx) -> bool {
    if app.bots_ui.memory_page.pending_deletes.iter().all(|delete| delete.undo.is_none()) {
        return false;
    }
    let offered: Vec<ToastId> =
        app.toasts.placements().into_iter().filter(|toast| !toast.removed).map(|toast| toast.id).collect();
    let sent = send(app, |toast| !chat_open || !offered.contains(&toast));
    if !sent {
        app.periodic_wakes.ask(tx, "bot-memory-undo", Duration::from_millis(250));
    }
    sent
}

/// Quitting carries out every delete that is waiting or was not answered yet.
pub(crate) fn delete_before_quit(app: &mut App) {
    let bot_id = app.bots_ui.memory_page.bot_id.clone();
    for delete in std::mem::take(&mut app.bots_ui.memory_page.pending_deletes) {
        let target = match delete.target {
            BotMemoryTarget::User => StoredTarget::User,
            BotMemoryTarget::Memory => StoredTarget::Memory,
        };
        let edit = StoredEdit::Remove { target, entry_id: delete.entry_id };
        // One the Bot removed meanwhile is refused as not found: it is gone either way.
        if let Err(error) = app.services.bots.runtime.memory.edit(&BotMemoryEditInput { bot_id: bot_id.clone(), edit })
        {
            eprintln!("[bots] A memory could not be deleted while quitting: {error}");
        }
    }
}
