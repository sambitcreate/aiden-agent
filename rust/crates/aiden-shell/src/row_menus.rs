//! The menus of chat rows that need more than Rename and Delete: a paired computer's chat (TS
//! `sidebar/remote-chat-row-menu.tsx`) and an Inbox row's Pin, Mark done and Snooze (TS
//! `sidebar/inbox-triage-menu.tsx`).

use aiden_shell_core::inbox::{InboxRowActionKind, InboxTriageOffer};
use aiden_ui::components::overlay::{MenuEntry, MenuItem};

/// What a remote row's menu can do (TS `RemoteChatRowActionId`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoteRowActionId {
    Open,
    MarkRead,
    Rename,
}

/// One granted action of a remote row (TS `RemoteChatRowAction`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RemoteRowAction {
    pub id: RemoteRowActionId,
    /// The host can't take it right now.
    pub disabled: bool,
}

/// The row's triage items (TS `InboxTriageMenuOptions`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TriageMenu {
    /// The chat is pinned, so the first item unpins it.
    pub pinned: bool,
    pub offer: InboxTriageOffer,
    /// The host can't take writes right now.
    pub disabled: bool,
    /// The Snooze submenu is open.
    pub snooze_open: bool,
}

/// `CHAT_ROW_INBOX_ACTIONS[kind].label`: the hover icon's tooltip and the menu item's name.
#[must_use]
pub const fn inbox_action_label(kind: InboxRowActionKind) -> &'static str {
    match kind {
        InboxRowActionKind::MarkRead => "Mark read",
        InboxRowActionKind::Acknowledge => "Acknowledge",
    }
}

/// The Inbox row's one action as a menu item.
#[must_use]
pub fn inbox_action_entry(kind: InboxRowActionKind) -> MenuEntry {
    MenuEntry::Item(MenuItem::new("inbox-action", inbox_action_label(kind)))
}

/// `inboxTriageMenuItems`: Pin (or Unpin), Mark done and Snooze. A Done row offers Mark not done
/// and a snoozed one Unsnooze in their place; a row that waits on the person or runs offers Pin
/// alone, and Unsnooze too while a snooze holds.
#[must_use]
pub fn inbox_triage_entries(menu: &TriageMenu) -> Vec<MenuEntry> {
    let item = |id: &str, label: &str| MenuItem::new(id, label).disabled(menu.disabled);
    let mut out =
        vec![MenuEntry::Item(if menu.pinned { item("inbox-unpin", "Unpin") } else { item("inbox-pin", "Pin") })];
    if menu.offer.done_and_snooze {
        out.push(MenuEntry::Item(if menu.offer.done {
            item("inbox-undone", "Mark not done")
        } else {
            item("inbox-done", "Mark done")
        }));
    }
    if menu.offer.snoozed {
        out.push(MenuEntry::Item(item("inbox-unsnooze", "Unsnooze")));
    } else if menu.offer.done_and_snooze {
        out.push(MenuEntry::Sub { item: item("inbox-snooze", "Snooze"), open: menu.snooze_open });
    }
    out
}

/// `remoteChatRowMenu`: one item per action its host grants, in the actions' order. `inbox` is
/// `Some` on an Inbox row: its one action (or none) takes Mark read's place after Open, and
/// `triage` follows it.
#[must_use]
pub fn remote_chat_row_menu(
    actions: &[RemoteRowAction],
    inbox: Option<Option<InboxRowActionKind>>,
    triage: Option<&TriageMenu>,
) -> Vec<MenuEntry> {
    let mut out = Vec::new();
    for action in actions {
        match action.id {
            RemoteRowActionId::Open => {
                out.push(MenuEntry::Item(MenuItem::new("remote-open", "Open").disabled(action.disabled)));
                out.extend(inbox.flatten().map(inbox_action_entry));
                if let Some(triage) = triage {
                    out.extend(inbox_triage_entries(triage));
                    if actions.iter().any(|a| a.id == RemoteRowActionId::Rename) {
                        out.push(MenuEntry::Separator);
                    }
                }
            }
            RemoteRowActionId::MarkRead if inbox.is_none() => {
                out.push(MenuEntry::Item(MenuItem::new("remote-mark-read", "Mark read").disabled(action.disabled)));
            }
            RemoteRowActionId::MarkRead => {}
            RemoteRowActionId::Rename => {
                out.push(MenuEntry::Item(MenuItem::new("rename", "Rename").disabled(action.disabled)));
            }
        }
    }
    out
}
