//! The shell's dialogs: Rename chat (from a row's menu or the title menu) and the delete
//! confirmations (Delete this chat? / Delete n chats?). A bulk delete runs one chat at a time
//! and stops at the first failure, keeping the rest selected.

use aiden_ui::components::field::{Focus, input};
use aiden_ui::components::overlay::{
    AlertFrame, DialogActions, DialogFrame, DialogLayer, DialogSize, alert_dialog_small_description, dialog,
    dialog_footer,
};
use aiden_ui::dialog_enter::{DialogEnterTarget, should_submit_dialog_on_enter};
use rune::{El, KeyEvent, Tx, col, text};

use crate::host::{ShellDialog, ShellHost, ShellUiAccess};
use crate::look::Look;
use crate::selection::{bulk_failure_message, run_in_order};
use crate::sidebar::{chat_key, sync_rows};

/// The dialogs' keys.
pub const RENAME_KEY: &str = "rename-chat";
pub const RENAME_INPUT: &str = "rename-chat-input";
pub const DELETE_KEY: &str = "delete-chat";

/// Opens Rename chat for `chat` with its title, focusing the field.
pub fn open_rename<H: ShellUiAccess>(
    s: &mut H,
    chat: &str,
    title: &str,
    from_title: bool,
    opener: Option<&str>,
    tx: &mut Tx,
) {
    s.ui_mut().rename_edit = rune::TextEdit::new(title);
    s.ui_mut().open_dialog(ShellDialog::Rename { chat: chat.to_owned(), from_title }, opener);
    tx.focus_when_shown(RENAME_INPUT, false);
}

/// Opens Delete this chat? / Delete n chats? for `ids` and focuses Cancel for keyboard use.
pub fn open_delete<H: ShellUiAccess>(
    s: &mut H,
    chats: Vec<(String, String)>,
    return_to: Option<String>,
    opener: Option<&str>,
    tx: &mut Tx,
) {
    s.ui_mut().open_dialog(ShellDialog::Delete { chats, return_to }, opener);
    tx.focus_when_shown(format!("{DELETE_KEY}-cancel"), tx.focus_visible());
}

fn close<H: ShellUiAccess>(s: &mut H, tx: &mut Tx) {
    let opener = s.ui().dialog_state.opener.clone();
    s.ui_mut().close_dialog();
    if let Some(o) = opener {
        tx.return_focus(o, tx.focus_visible());
    }
}

/// The paired computer's chat a row key names.
fn remote_chat<H: ShellHost>(s: &H, key: &str) -> Option<crate::host::SidebarRemoteChatRef> {
    s.remote_sidebar()?.chats.iter().find(|c| c.id == key)?.remote.clone()
}

/// Save: the trimmed name, to the row's chat or the open chat. A failure stays open and says so.
pub fn commit_rename<H: ShellHost>(s: &mut H, tx: &mut Tx) {
    let Some(ShellDialog::Rename { chat, from_title }) = s.ui().dialog.clone() else { return };
    let next = s.ui().rename_edit.text.trim().to_owned();
    if next.is_empty() || s.ui().dialog_state.busy {
        return;
    }
    if let Some(remote) = remote_chat(s, &chat).filter(|_| !from_title) {
        match s.rename_remote_chat(&chat, &remote, &next) {
            Ok(()) => s.ui_mut().dialog_state.busy = true,
            Err(error) => {
                close(s, tx);
                s.ui_mut().notice = Some(error);
            }
        }
        return;
    }
    let result = if from_title { s.rename_open_chat(&next) } else { s.rename_chat(&chat, &next) };
    match result {
        Ok(()) => close(s, tx),
        Err(e) => s.ui_mut().notice = Some(if e.is_empty() { "Couldn't rename this chat.".to_owned() } else { e }),
    }
}

/// The paired computer answered what [`commit_rename`] asked about the row `row`.
pub fn settle_remote_rename<H: ShellHost>(s: &mut H, row: &str, result: Result<(), String>, tx: &mut Tx) {
    let open = matches!(&s.ui().dialog, Some(ShellDialog::Rename { chat, .. }) if chat == row);
    if open {
        s.ui_mut().dialog_state.busy = false;
        if result.is_ok() {
            close(s, tx);
        }
    }
    if let Err(error) = result {
        s.ui_mut().notice = Some(error);
    }
}

/// `submitOnEnter`: Enter in the name field, or Mod+Enter from anywhere in the dialog, saves.
fn submit_rename<H: ShellHost>(s: &mut H, ev: &KeyEvent, target: DialogEnterTarget, tx: &mut Tx) -> bool {
    let composing = target == DialogEnterTarget::TextField && s.ui().rename_edit.is_composing();
    let submit = should_submit_dialog_on_enter(ev, composing, target);
    if submit {
        commit_rename(s, tx);
    }
    submit
}

/// Delete: one chat at a time, stopping at the first failure. Deleted chats leave the selection;
/// focus goes where the deleted row's neighbour is.
pub fn commit_delete<H: ShellHost>(s: &mut H, tx: &mut Tx) {
    let Some(ShellDialog::Delete { chats, return_to }) = s.ui().dialog.clone() else { return };
    let ids: Vec<String> = chats.iter().map(|(id, _)| id.clone()).collect();
    let result = run_in_order(&ids, |id| s.delete_chat(id));
    if let Some(err) = &result.error {
        s.ui_mut().notice = Some(bulk_failure_message("Deleted", &result, ids.len(), err));
    }
    let deleted_any = !result.done.is_empty();
    s.ui_mut().close_dialog();
    sync_rows(s, tx);
    let target = return_to.filter(|k| !result.done.iter().any(|d| chat_key(d) == *k));
    if let Some(k) = target {
        tx.focus(k, tx.focus_visible());
    } else if deleted_any {
        // The row that opened the dialog is gone: its opener is too, so the return lands on the
        // composer's entry or the app's focus root instead of being lost (TS `restoreFocus`).
        let mut closing = s.ui().dialog_state.closing.clone();
        closing.opener_present = false;
        aiden_ui::focus_return::return_closing_focus(None, &closing, tx.focus_visible(), tx);
    }
}

/// The open dialog, if any.
pub fn shell_dialog<H: ShellHost>(h: &H, look: &Look) -> Option<El> {
    let ui = h.ui();
    let state = &ui.dialog_state;
    let viewport = ui.viewport;
    match ui.dialog.as_ref()? {
        ShellDialog::Rename { chat, from_title } => {
            let remote = remote_chat(h, chat).filter(|_| !*from_title);
            let description = remote.map_or_else(
                || "Choose the name shown for this conversation in the sidebar.".to_owned(),
                |r| format!("Choose the name shown for this conversation on {}.", r.host_label),
            );
            let edit = &ui.rename_edit;
            let field = input::<H>(
                RENAME_INPUT,
                "Chat name",
                edit,
                |s: &mut H| &mut s.ui_mut().rename_edit,
                "Chat name",
                (false, false),
                Focus { focused: ui.dialog_input_focused, set: |s: &mut H, on| s.ui_mut().dialog_input_focused = on },
                &look.p,
                &look.t,
            )
            .on_key(|s: &mut H, ev, tx| submit_rename(s, ev, DialogEnterTarget::TextField, tx));
            let footer = dialog_footer(
                DialogActions::<H> {
                    key: RENAME_KEY,
                    cancel_label: None,
                    confirm_label: Some("Save"),
                    confirm_hidden: false,
                    confirm_disabled: edit.text.trim().is_empty() || state.busy,
                    confirm_destructive: false,
                    on_cancel: Box::new(|s: &mut H, tx: &mut Tx| close(s, tx)),
                    on_confirm: Box::new(|s: &mut H, tx: &mut Tx| commit_rename(s, tx)),
                },
                state,
                &look.p,
                &look.t,
            );
            Some(
                dialog(
                    DialogFrame {
                        key: RENAME_KEY,
                        title: "Rename chat",
                        description: Some(&description),
                        size: DialogSize::Default,
                        layer: DialogLayer::Modal,
                        viewport,
                    },
                    state,
                    field,
                    Some(footer),
                    |s: &mut H, tx: &mut Tx| close(s, tx),
                    &look.m,
                    &look.p,
                    &look.t,
                )
                .on_key(|s: &mut H, ev, tx| submit_rename(s, ev, DialogEnterTarget::Other, tx)),
            )
        }
        ShellDialog::Delete { chats, .. } => {
            let single = chats.len() == 1;
            let title = if single { "Delete this chat?".to_owned() } else { format!("Delete {} chats?", chats.len()) };
            let mut description = match chats.first() {
                Some((_, t)) if single => format!("“{t}” and its messages will be permanently removed."),
                _ => "These chats and their messages will be permanently removed.".to_owned(),
            };
            let ids: Vec<String> = chats.iter().map(|(id, _)| id.clone()).collect();
            let note = h.chat_delete_task_note(&ids);
            if !note.is_empty() {
                description = format!("{description} {note}");
            }
            let body = (!single).then(|| {
                let mut list = col().key(format!("{DELETE_KEY}-list")).role("list").gap(4.0);
                for (_, t) in chats {
                    list =
                        list.child(text(t.clone()).role("listitem").font(look.t.small).color(look.p.text).truncate());
                }
                list
            });
            let footer = dialog_footer(
                DialogActions::<H> {
                    key: DELETE_KEY,
                    cancel_label: None,
                    confirm_label: Some(if state.busy { "Deleting…" } else { "Delete" }),
                    confirm_hidden: false,
                    confirm_disabled: false,
                    confirm_destructive: true,
                    on_cancel: Box::new(|s: &mut H, tx: &mut Tx| close(s, tx)),
                    on_confirm: Box::new(|s: &mut H, tx: &mut Tx| commit_delete(s, tx)),
                },
                state,
                &look.p,
                &look.t,
            );
            Some(alert_dialog_small_description(
                AlertFrame {
                    key: DELETE_KEY,
                    title: &title,
                    description: Some(&description),
                    layer: DialogLayer::Modal,
                    viewport,
                },
                state,
                body,
                footer,
                |s: &mut H, tx: &mut Tx| close(s, tx),
                &look.m,
                &look.p,
                &look.t,
            ))
        }
    }
}
